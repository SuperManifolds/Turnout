//! What to paint for a layer's cover while some tiles are still loading. Each
//! cell shows its exact tile, else its decoded children with ancestor patches on
//! the missing quadrants, else its nearest decoded ancestor. Draw operations of
//! one layer never overlap, so layer opacity is never applied twice.

use crate::tile_cover::{MAX_TILE_ZOOM, Placed, TileId};
use crate::web_mercator::Rect;

/// One `paint_image` call: draw `tile` stretched over `image`, clipped to `clip`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawOp {
    pub tile: TileId,
    pub clip: Rect,
    pub image: Rect,
}

/// The draw operations for `cover`, given which tiles are decoded. Ancestors
/// are searched at most `max_ancestor_depth` levels up. Coarser tiles come
/// first, and cells keep the cover's centre-out order within a level.
pub fn plan(
    cover: &[Placed],
    ready: impl Fn(TileId) -> bool,
    max_ancestor_depth: u8,
) -> Vec<DrawOp> {
    let mut ops = Vec::with_capacity(cover.len());
    for cell in cover {
        plan_cell(cell, &ready, max_ancestor_depth, &mut ops);
    }
    ops.sort_by_key(|op| op.tile.z);
    ops
}

/// Overdraw magnified images by at least half a texel so linear filtering
/// cannot sample the adjacent atlas entry. Grow by whole device pixels so
/// snapping both edges leaves the same margin. At 1:1 keep exact sampling.
#[must_use]
pub fn bleed(op: &DrawOp, texels: u32, scale: f32) -> Rect {
    let scale = f64::from(scale);
    let texels = f64::from(texels.max(1));
    let margin = |extent: f64| {
        let ratio = extent * scale / texels;
        if ratio > 1.0 {
            (ratio / 2.0).ceil() / scale
        } else {
            0.0
        }
    };
    let x = margin(op.image.w);
    let y = margin(op.image.h);
    Rect::from_edges(
        op.image.x - x,
        op.image.y - y,
        op.image.right() + x,
        op.image.bottom() + y,
    )
}

fn plan_cell(cell: &Placed, ready: &impl Fn(TileId) -> bool, depth: u8, ops: &mut Vec<DrawOp>) {
    if ready(cell.id) {
        ops.push(DrawOp {
            tile: cell.id,
            clip: cell.rect,
            image: cell.rect,
        });
        return;
    }
    let children = (cell.id.z < MAX_TILE_ZOOM).then(|| cell.id.children());
    let Some(children) = children.filter(|c| c.iter().any(|&child| ready(child))) else {
        ops.extend(ancestor_op(cell, cell.rect, ready, depth));
        return;
    };
    for (child, quadrant) in children.into_iter().zip(quadrants(cell.rect)) {
        if ready(child) {
            ops.push(DrawOp {
                tile: child,
                clip: quadrant,
                image: quadrant,
            });
        } else {
            ops.extend(ancestor_op(cell, quadrant, ready, depth));
        }
    }
}

/// The nearest decoded ancestor of `cell`, drawn over `clip`.
fn ancestor_op(
    cell: &Placed,
    clip: Rect,
    ready: &impl Fn(TileId) -> bool,
    depth: u8,
) -> Option<DrawOp> {
    (1..=depth)
        .map_while(|levels| cell.id.ancestor(levels).map(|a| (levels, a)))
        .find(|&(_, ancestor)| ready(ancestor))
        .map(|(levels, ancestor)| DrawOp {
            tile: ancestor,
            clip,
            image: ancestor_rect(cell, levels),
        })
}

/// Where the ancestor `levels` up from `cell` lies on screen, derived from the
/// cell's own rectangle.
fn ancestor_rect(cell: &Placed, levels: u8) -> Rect {
    let scale = f64::from(1u32 << levels);
    let mask = (1u32 << levels) - 1;
    let offset_x = f64::from(cell.id.x & mask);
    let offset_y = f64::from(cell.id.y & mask);
    Rect {
        x: cell.rect.x - offset_x * cell.rect.w,
        y: cell.rect.y - offset_y * cell.rect.h,
        w: cell.rect.w * scale,
        h: cell.rect.h * scale,
    }
}

/// The four quadrants of `r` in [`TileId::children`] order. Edges are shared
/// exactly, since the midpoint is the same value for both halves.
fn quadrants(r: Rect) -> [Rect; 4] {
    let (left, top, right, bottom) = (r.x, r.y, r.right(), r.bottom());
    let mid_x = r.x + r.w / 2.0;
    let mid_y = r.y + r.h / 2.0;
    [
        Rect::from_edges(left, top, mid_x, mid_y),
        Rect::from_edges(mid_x, top, right, mid_y),
        Rect::from_edges(left, mid_y, mid_x, bottom),
        Rect::from_edges(mid_x, mid_y, right, bottom),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_camera::{Camera, Viewport};
    use crate::tile_budget::MAX_ANCESTOR_DEPTH;
    use crate::tile_cover::{LevelPolicy, TileGrid, cover};
    use crate::web_mercator::WorldPoint;
    use std::collections::HashSet;

    const GRID: TileGrid = TileGrid {
        logical_size: 256.0,
        min_zoom: 0,
        max_native_zoom: 22,
        bounds: None,
    };

    fn cell(z: u8, x: u32, y: u32, rect: Rect) -> Placed {
        Placed {
            id: TileId { z, x, y },
            rect,
        }
    }

    fn square(x: f64, y: f64, size: f64) -> Rect {
        Rect {
            x,
            y,
            w: size,
            h: size,
        }
    }

    fn ready_set(tiles: &[TileId]) -> impl Fn(TileId) -> bool + '_ {
        move |t| tiles.contains(&t)
    }

    fn assert_disjoint(ops: &[DrawOp]) {
        for (i, a) in ops.iter().enumerate() {
            for b in &ops[i + 1..] {
                assert_eq!(a.clip.intersection(&b.clip), None, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn exact_tile_when_ready() {
        let c = cell(10, 533, 337, square(40.0, 60.0, 256.0));
        let ops = plan(
            &[c],
            ready_set(&[c.id, c.id.parent().expect("parent")]),
            MAX_ANCESTOR_DEPTH,
        );
        assert_eq!(
            ops,
            vec![DrawOp {
                tile: c.id,
                clip: c.rect,
                image: c.rect
            }]
        );
    }

    #[test]
    fn ancestor_is_clipped_to_the_cell() {
        // Tile (10, 533, 337) is cell (1, 1) of the 4 x 4 block under its z8
        // ancestor (8, 133, 84): 533 = 4 * 133 + 1, 337 = 4 * 84 + 1.
        let c = cell(10, 533, 337, square(100.0, 50.0, 200.0));
        let grandparent = TileId {
            z: 8,
            x: 133,
            y: 84,
        };
        let ops = plan(&[c], ready_set(&[grandparent]), MAX_ANCESTOR_DEPTH);
        assert_eq!(
            ops,
            vec![DrawOp {
                tile: grandparent,
                clip: c.rect,
                image: square(-100.0, -150.0, 800.0)
            }]
        );
    }

    #[test]
    fn nearest_ancestor_wins() {
        let c = cell(10, 533, 337, square(0.0, 0.0, 256.0));
        let parent = c.id.parent().expect("parent");
        let grandparent = c.id.ancestor(2).expect("grandparent");
        let ops = plan(&[c], ready_set(&[grandparent, parent]), MAX_ANCESTOR_DEPTH);
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].tile, parent);
    }

    #[test]
    fn children_with_ancestor_patches_on_missing_quadrants() {
        let c = cell(10, 533, 337, square(0.0, 0.0, 256.0));
        let [top_left, _, _, bottom_right] = c.id.children();
        let parent = c.id.parent().expect("parent");
        let ops = plan(
            &[c],
            ready_set(&[top_left, bottom_right, parent]),
            MAX_ANCESTOR_DEPTH,
        );
        assert_eq!(ops.len(), 4);
        assert_eq!(ops.iter().filter(|op| op.tile == parent).count(), 2);
        let patches: HashSet<(u64, u64)> = ops
            .iter()
            .filter(|op| op.tile == parent)
            .map(|op| (op.clip.x.to_bits(), op.clip.y.to_bits()))
            .collect();
        let expected: HashSet<(u64, u64)> = [(128.0f64, 0.0f64), (0.0, 128.0)]
            .iter()
            .map(|(x, y)| (x.to_bits(), y.to_bits()))
            .collect();
        assert_eq!(
            patches, expected,
            "patches cover only top-right and bottom-left"
        );
        assert!(ops.contains(&DrawOp {
            tile: top_left,
            clip: square(0.0, 0.0, 128.0),
            image: square(0.0, 0.0, 128.0)
        }));
        assert!(ops.contains(&DrawOp {
            tile: bottom_right,
            clip: square(128.0, 128.0, 128.0),
            image: square(128.0, 128.0, 128.0)
        }));
        assert_eq!(ops[0].tile, parent, "ancestors are drawn first");
        assert_disjoint(&ops);
    }

    #[test]
    fn children_without_ancestor_leave_missing_quadrants_empty() {
        let c = cell(10, 533, 337, square(0.0, 0.0, 256.0));
        let [top_left, ..] = c.id.children();
        let ops = plan(&[c], ready_set(&[top_left]), MAX_ANCESTOR_DEPTH);
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].tile, top_left);
    }

    #[test]
    fn ancestor_search_stops_at_depth_cap() {
        let c = cell(10, 533, 337, square(0.0, 0.0, 256.0));
        let deep = c.id.ancestor(MAX_ANCESTOR_DEPTH + 1).expect("ancestor");
        assert_eq!(
            plan(&[c], ready_set(&[deep]), MAX_ANCESTOR_DEPTH),
            Vec::new()
        );
        let at_cap = c.id.ancestor(MAX_ANCESTOR_DEPTH).expect("ancestor");
        assert_eq!(
            plan(&[c], ready_set(&[at_cap]), MAX_ANCESTOR_DEPTH)[0].tile,
            at_cap
        );
        let root = cell(1, 1, 0, square(0.0, 0.0, 256.0));
        assert_eq!(
            plan(&[root], ready_set(&[]), MAX_ANCESTOR_DEPTH),
            Vec::new()
        );
    }

    /// Deterministic pseudo-random choice of which tiles are decoded.
    fn decoded(t: TileId, seed: u64) -> bool {
        let mut h = seed ^ (u64::from(t.z) << 56) ^ (u64::from(t.x) << 28) ^ u64::from(t.y);
        h = (h ^ (h >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        h = (h ^ (h >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        (h ^ (h >> 33)).is_multiple_of(3)
    }

    #[test]
    fn fallback_plans_never_overlap() {
        let vp = Viewport {
            width: 1512.0,
            height: 982.0,
        };
        for seed in 0..200u64 {
            let cam = Camera {
                center: WorldPoint {
                    x: 0.5 + seed as f64 * 1e-4,
                    y: 0.33 + seed as f64 * 7e-5,
                },
                zoom: 6.0 + seed as f64 * 0.061,
            };
            let placed = cover(&cam, vp, &GRID, LevelPolicy::Round);
            let ops = plan(&placed, |t| decoded(t, seed), MAX_ANCESTOR_DEPTH);
            assert!(!ops.is_empty(), "seed {seed}");
            assert_disjoint(&ops);
            let clip_area: f64 = ops.iter().map(|op| op.clip.area()).sum();
            let cover_area: f64 = placed.iter().map(|p| p.rect.area()).sum();
            assert!(clip_area <= cover_area + 1e-6, "seed {seed}");
            for op in &ops {
                assert!(
                    placed
                        .iter()
                        .any(|p| p.rect.intersection(&op.clip) == Some(op.clip)),
                    "{op:?} leaves its cell"
                );
                assert!(
                    op.image.intersection(&op.clip) == Some(op.clip),
                    "{op:?} clip outside image"
                );
            }
            assert!(
                ops.windows(2).all(|w| w[0].tile.z <= w[1].tile.z),
                "coarser first, seed {seed}"
            );
        }
    }

    #[test]
    fn bleed_only_grows_magnified_images_by_whole_device_pixels() {
        let op = DrawOp {
            tile: TileId { z: 3, x: 1, y: 2 },
            clip: square(10.0, 20.0, 512.0),
            image: square(10.0, 20.0, 512.0),
        };
        assert_eq!(bleed(&op, 512, 1.0), op.image);
        assert_eq!(bleed(&op, 256, 1.0), square(9.0, 19.0, 514.0));
        assert_eq!(bleed(&op, 384, 2.0), square(9.0, 19.0, 514.0));
    }
}
