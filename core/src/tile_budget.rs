//! Memory budget for decoded preview tiles: a byte-bounded LRU that protects
//! visible tiles, and the quality ladder that keeps them inside the budget.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use crate::map_camera::{Camera, Viewport};
use crate::tile_cover::{LevelPolicy, TileGrid, tile_level, worst_case_count};

/// Decoded bytes the preview can hold. Each tile also costs a GPU atlas copy.
pub const DECODED_BUDGET: usize = 48 << 20;
/// Keep small views at 24 MiB, growing only to fit larger covers plus room
/// for fallbacks and recently seen tiles when panning back.
const MIN_DECODED_BUDGET: usize = 24 << 20;
const PAN_RESERVE: usize = 6 << 20;
pub const VISIBLE_BUDGET: usize = DECODED_BUDGET - PAN_RESERVE;
/// How many levels up the planner looks for a fallback tile.
pub const MAX_ANCESTOR_DEPTH: u8 = 4;
/// Display scale from which a screen counts as high-DPI and gets sharp tiles and
/// floor levels.
pub const HIDPI_SCALE: f32 = 1.5;
/// Bytes per decoded pixel (BGRA8).
const BYTES_PER_PIXEL: usize = 4;

/// Steps of the quality ladder, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rung {
    /// Every layer with `@2x` tiles sharp (high-DPI screens only).
    L0,
    /// Only the topmost layer with `@2x` tiles (ORM) sharp (high-DPI screens only).
    L1,
    /// Standard tiles everywhere.
    L2,
    /// Standard tiles at floor levels, on 1x screens too.
    L3,
    /// Standard tiles one level coarser than floor, scaled to cover the view.
    Parent,
    /// As Parent, loaded centre-out until the budget is full.
    L4,
}

/// What one visible layer costs, listed in draw order, bottom first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerDemand {
    pub grid: TileGrid,
    /// Pixel width of a sharp (`@2x`) tile.
    pub sharp_px: u32,
    /// Pixel width of a standard tile.
    pub standard_px: u32,
    pub hidpi_capable: bool,
}

impl LayerDemand {
    /// Bytes held by one decoded tile.
    #[must_use]
    pub fn tile_bytes(self, sharp: bool) -> usize {
        let px = if sharp {
            self.sharp_px
        } else {
            self.standard_px
        } as usize;
        px * px * BYTES_PER_PIXEL
    }
}

impl Rung {
    /// Doubling the logical span picks the parent level in `tile_level`
    /// without changing the camera, native zoom limits or source bounds.
    #[must_use]
    pub fn grid(self, mut grid: TileGrid) -> TileGrid {
        if matches!(self, Rung::Parent | Rung::L4) {
            grid.logical_size *= 2.0;
        }
        grid
    }

    /// How tile levels are picked at this rung on a screen of `scale`.
    #[must_use]
    pub fn level_policy(self, scale: f32) -> LevelPolicy {
        if is_hidpi(scale) || self >= Rung::L3 {
            LevelPolicy::Floor
        } else {
            LevelPolicy::Round
        }
    }

    /// Which of `demands` load sharp tiles at this rung on a screen of `scale`.
    #[must_use]
    pub fn sharp_layers(self, scale: f32, demands: &[LayerDemand]) -> Vec<bool> {
        let topmost = demands.iter().rposition(|d| d.hidpi_capable);
        demands
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let allowed = match self {
                    Rung::L0 => true,
                    Rung::L1 => Some(i) == topmost,
                    Rung::L2 | Rung::L3 | Rung::Parent | Rung::L4 => false,
                };
                allowed && d.hidpi_capable && is_hidpi(scale)
            })
            .collect()
    }

    /// Bound across all pan positions at this zoom. Pricing the actual tile
    /// span lets fractional zooms regain detail without switching levels when
    /// a single row or column comes into view.
    #[must_use]
    pub fn visible_bytes(
        self,
        camera: &Camera,
        vp: Viewport,
        scale: f32,
        demands: &[LayerDemand],
    ) -> usize {
        let policy = self.level_policy(scale);
        let world = camera.world_size();
        demands
            .iter()
            .zip(self.sharp_layers(scale, demands))
            .map(|(d, sharp)| {
                let mut grid = self.grid(d.grid);
                let z = tile_level(camera.zoom, &grid, policy);
                grid.logical_size = world / f64::from(1u32 << z);
                worst_case_count(vp, &grid, LevelPolicy::Floor) * d.tile_bytes(sharp)
            })
            .sum()
    }
}

/// The best rung that leaves room for the pan reserve. Standard-DPI screens
/// start at L2 since sharp tiles are for high-DPI screens only.
#[must_use]
pub fn choose_rung(camera: &Camera, vp: Viewport, scale: f32, demands: &[LayerDemand]) -> Rung {
    let ladder: &[Rung] = if is_hidpi(scale) {
        &[Rung::L0, Rung::L1, Rung::L2, Rung::Parent]
    } else {
        &[Rung::L2, Rung::L3, Rung::Parent]
    };
    ladder
        .iter()
        .copied()
        .find(|rung| rung.visible_bytes(camera, vp, scale, demands) <= VISIBLE_BUDGET)
        .unwrap_or(Rung::L4)
}

/// Size the store from the distinct tiles in this frame's cover. Wrapped
/// world copies count once and bounded sources only pay for tiles in view.
#[must_use]
pub fn decoded_budget(visible_bytes: usize) -> usize {
    visible_bytes
        .saturating_add(PAN_RESERVE)
        .clamp(MIN_DECODED_BUDGET, DECODED_BUDGET)
}

fn is_hidpi(scale: f32) -> bool {
    scale >= HIDPI_SCALE
}

/// A least-recently-used set of keys bounded by the bytes each one holds.
/// Pinned keys, the ones the current frame paints, are never evicted, so the
/// total can exceed the budget while the pinned set alone does.
#[derive(Debug)]
pub struct ByteLru<K> {
    entries: HashMap<K, Entry>,
    /// Keys by last use, oldest first.
    order: BTreeMap<u64, K>,
    clock: u64,
    used: usize,
    budget: usize,
    pinned: HashSet<K>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    bytes: usize,
    stamp: u64,
}

impl<K: Clone + Eq + Hash> ByteLru<K> {
    #[must_use]
    pub fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            clock: 0,
            used: 0,
            budget,
            pinned: HashSet::new(),
        }
    }

    /// Adds or resizes `key` as the most recently used entry, then evicts the
    /// least recently used unpinned entries until the total fits. Returns the
    /// evicted keys, oldest first. `key` itself goes last, only if nothing else
    /// can.
    pub fn insert(&mut self, key: K, bytes: usize) -> Vec<K> {
        if let Some(old) = self.entries.get(&key).copied() {
            self.used -= old.bytes;
            self.order.remove(&old.stamp);
        }
        let stamp = self.tick();
        self.order.insert(stamp, key.clone());
        self.entries.insert(key, Entry { bytes, stamp });
        self.used += bytes;
        self.evict()
    }

    /// Marks `key` as just used. Returns whether it is present.
    pub fn touch(&mut self, key: &K) -> bool {
        let Some(old) = self.entries.get(key).map(|e| e.stamp) else {
            return false;
        };
        let stamp = self.tick();
        if let Some(k) = self.order.remove(&old) {
            self.order.insert(stamp, k);
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.stamp = stamp;
        }
        true
    }

    /// Replaces the pinned set with `keys`, the tiles this frame paints, marks
    /// the present ones as used in the order given, and evicts what no longer
    /// fits now that the previous frame's tiles are unpinned.
    pub fn pin_frame(&mut self, keys: impl IntoIterator<Item = K>) -> Vec<K> {
        let keys: Vec<K> = keys.into_iter().collect();
        for key in &keys {
            self.touch(key);
        }
        self.pinned = keys.into_iter().collect();
        self.evict()
    }

    /// Changes the byte limit and returns the unpinned entries that no longer fit.
    pub fn set_budget(&mut self, budget: usize) -> Vec<K> {
        self.budget = budget;
        self.evict()
    }

    /// Drops `key`, pinned or not, returning the bytes it held.
    pub fn remove(&mut self, key: &K) -> Option<usize> {
        self.pinned.remove(key);
        let entry = self.entries.remove(key)?;
        self.order.remove(&entry.stamp);
        self.used -= entry.bytes;
        Some(entry.bytes)
    }

    #[must_use]
    pub fn used(&self) -> usize {
        self.used
    }

    #[must_use]
    pub fn budget(&self) -> usize {
        self.budget
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    #[must_use]
    pub fn is_pinned(&self, key: &K) -> bool {
        self.pinned.contains(key)
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn evict(&mut self) -> Vec<K> {
        let mut excess = self.used.saturating_sub(self.budget);
        if excess == 0 {
            return Vec::new();
        }
        let mut victims = Vec::new();
        for key in self.order.values() {
            if excess == 0 {
                break;
            }
            if self.pinned.contains(key) {
                continue;
            }
            excess = excess.saturating_sub(self.entries[key].bytes);
            victims.push(key.clone());
        }
        for key in &victims {
            self.remove(key);
        }
        victims
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;

    fn grid(logical_size: f64, max_native_zoom: u8) -> TileGrid {
        TileGrid {
            logical_size,
            min_zoom: 0,
            max_native_zoom,
            bounds: None,
        }
    }

    fn base() -> LayerDemand {
        LayerDemand {
            grid: grid(256.0, 20),
            sharp_px: 512,
            standard_px: 256,
            hidpi_capable: true,
        }
    }

    fn group() -> LayerDemand {
        LayerDemand {
            grid: grid(256.0, 22),
            sharp_px: 256,
            standard_px: 256,
            hidpi_capable: false,
        }
    }

    fn orm() -> LayerDemand {
        LayerDemand {
            grid: grid(512.0, 19),
            sharp_px: 1024,
            standard_px: 512,
            hidpi_capable: true,
        }
    }

    /// Base, `groups` overlay groups, then ORM: the map's draw order.
    fn layers(groups: usize) -> Vec<LayerDemand> {
        let mut demands = vec![base()];
        demands.extend(std::iter::repeat_n(group(), groups));
        demands.push(orm());
        demands
    }

    /// The five screens of the map-widget memory table: logical size and scale.
    const SCREENS: [(&str, Viewport, f32); 5] = [
        (
            "A 1920x1080 @1x",
            Viewport {
                width: 1920.0,
                height: 1080.0,
            },
            1.0,
        ),
        (
            "B 1512x982 @2x",
            Viewport {
                width: 1512.0,
                height: 982.0,
            },
            2.0,
        ),
        (
            "C 1920x1080 @2x",
            Viewport {
                width: 1920.0,
                height: 1080.0,
            },
            2.0,
        ),
        (
            "D 2560x1440 @1x",
            Viewport {
                width: 2560.0,
                height: 1440.0,
            },
            1.0,
        ),
        (
            "E 2560x1440 @1.5",
            Viewport {
                width: 2560.0,
                height: 1440.0,
            },
            1.5,
        ),
    ];

    /// Rung and visible MiB at integer zoom, for one and three groups.
    const TABLE: [(Rung, f64, Rung, f64); 5] = [
        (Rung::Parent, 19.0, Rung::Parent, 29.0),
        (Rung::L2, 29.5, Rung::Parent, 18.0),
        (Rung::Parent, 19.0, Rung::Parent, 29.0),
        (Rung::Parent, 24.0, Rung::Parent, 36.0),
        (Rung::Parent, 24.0, Rung::Parent, 36.0),
    ];

    fn camera(zoom: f64) -> Camera {
        Camera {
            center: crate::web_mercator::WorldPoint { x: 0.5, y: 0.5 },
            zoom,
        }
    }

    fn mib(bytes: usize) -> f64 {
        bytes as f64 / MIB as f64
    }

    #[test]
    fn reference_screens_fit_the_visible_budget() {
        for ((name, vp, scale), (one, one_mib, three, three_mib)) in SCREENS.into_iter().zip(TABLE)
        {
            for (groups, rung, cost) in [(1, one, one_mib), (3, three, three_mib)] {
                let demands = layers(groups);
                let cam = camera(12.0);
                let chosen = choose_rung(&cam, vp, scale, &demands);
                assert_eq!(chosen, rung, "{name} with {groups} group(s)");
                let bytes = chosen.visible_bytes(&cam, vp, scale, &demands);
                assert!(bytes <= VISIBLE_BUDGET);
                assert_eq!(mib(bytes), cost, "{name} with {groups} group(s)");
            }
        }
    }

    #[test]
    fn upper_rungs_match_the_memory_table_costs() {
        // HiDPI rows of the map-widget table: ORM + base + 1 group at L0 and L1.
        let demands = layers(1);
        let b = SCREENS[1];
        assert_eq!(
            mib(Rung::L0.visible_bytes(&camera(12.0), b.1, b.2, &demands)),
            91.75
        );
        assert_eq!(
            mib(Rung::L1.visible_bytes(&camera(12.0), b.1, b.2, &demands)),
            65.5
        );
        let c = SCREENS[2];
        assert_eq!(
            mib(Rung::L0.visible_bytes(&camera(12.0), c.1, c.2, &demands)),
            147.5
        );
        assert_eq!(
            mib(Rung::L1.visible_bytes(&camera(12.0), c.1, c.2, &demands)),
            107.0
        );
        let a = SCREENS[0];
        assert_eq!(
            mib(Rung::L2.visible_bytes(&camera(12.5), a.1, a.2, &demands)),
            70.0
        );
    }

    #[test]
    fn hidpi_rungs_pick_sharp_layers() {
        let demands = layers(1);
        assert_eq!(
            Rung::L0.sharp_layers(2.0, &demands),
            vec![true, false, true]
        );
        assert_eq!(
            Rung::L1.sharp_layers(2.0, &demands),
            vec![false, false, true]
        );
        assert_eq!(
            Rung::L2.sharp_layers(2.0, &demands),
            vec![false, false, false]
        );
        assert_eq!(
            Rung::L0.sharp_layers(1.0, &demands),
            vec![false, false, false]
        );
        assert_eq!(Rung::L2.level_policy(1.0), LevelPolicy::Round);
        assert_eq!(Rung::L3.level_policy(1.0), LevelPolicy::Floor);
        assert_eq!(Rung::L0.level_policy(1.5), LevelPolicy::Floor);
    }

    #[test]
    fn zoom_regains_detail_before_the_next_integer_level() {
        let (_, vp, scale) = SCREENS[3];
        let demands = layers(2);
        assert_eq!(
            choose_rung(&camera(12.0), vp, scale, &demands),
            Rung::Parent
        );
        assert_eq!(choose_rung(&camera(12.9), vp, scale, &demands), Rung::L3);
        assert_eq!(choose_rung(&camera(12.0), vp, scale, &layers(5)), Rung::L4);
        let small = Viewport {
            width: 512.0,
            height: 512.0,
        };
        assert_eq!(choose_rung(&camera(12.0), small, 2.0, &layers(1)), Rung::L0);
        assert_eq!(choose_rung(&camera(12.0), small, 1.0, &layers(1)), Rung::L2);
    }

    #[test]
    fn decoded_budget_grows_only_with_the_cover_and_is_capped() {
        assert_eq!(decoded_budget(0), 24 * MIB);
        assert_eq!(decoded_budget(30 * MIB), 36 * MIB);
        assert_eq!(decoded_budget(42 * MIB), 48 * MIB);
        assert_eq!(decoded_budget(50 * MIB), 48 * MIB);
    }

    #[test]
    fn evicts_least_recently_used_first() {
        let mut lru = ByteLru::new(3 * MIB);
        assert_eq!(lru.insert('a', MIB), Vec::<char>::new());
        assert_eq!(lru.insert('b', MIB), Vec::<char>::new());
        assert_eq!(lru.insert('c', MIB), Vec::<char>::new());
        assert!(lru.touch(&'a'));
        assert_eq!(lru.insert('d', MIB), vec!['b']);
        assert_eq!(lru.insert('e', 2 * MIB), vec!['c', 'a']);
        assert_eq!(lru.used(), 3 * MIB);
        assert!(lru.contains(&'d') && lru.contains(&'e'));
    }

    #[test]
    fn resizing_an_entry_updates_the_total() {
        let mut lru = ByteLru::new(4 * MIB);
        lru.insert(1u32, MIB);
        lru.insert(1u32, 3 * MIB);
        assert_eq!((lru.len(), lru.used()), (1, 3 * MIB));
        assert_eq!(lru.remove(&1), Some(3 * MIB));
        assert!(lru.is_empty());
        assert_eq!(lru.used(), 0);
    }

    #[test]
    fn pinned_entries_are_never_evicted() {
        let mut lru = ByteLru::new(2 * MIB);
        lru.insert(1u32, MIB);
        lru.insert(2u32, MIB);
        assert_eq!(lru.pin_frame([1u32, 2]), Vec::<u32>::new());
        assert_eq!(
            lru.insert(3, MIB),
            vec![3],
            "only the unpinned newcomer can go"
        );
        assert!(lru.contains(&1) && lru.contains(&2));
        lru.insert(4, 4 * MIB);
        assert!(lru.contains(&1) && lru.contains(&2));
        assert_eq!(lru.used(), 2 * MIB);
        assert_eq!(lru.pin_frame([1u32, 2, 5]), Vec::<u32>::new());
        lru.insert(5, 2 * MIB);
        assert_eq!(
            lru.used(),
            4 * MIB,
            "pinned set alone may exceed the budget"
        );
        assert_eq!(lru.pin_frame([5u32]), vec![1, 2]);
        assert_eq!(lru.used(), 2 * MIB);
    }

    #[test]
    fn random_workload_keeps_pins_and_budget() {
        let budget = 16 * MIB;
        let mut lru = ByteLru::new(budget);
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        for frame in 0..2000u64 {
            let pins: Vec<u64> = (0..next(8)).map(|_| next(64)).collect();
            lru.pin_frame(pins.iter().copied());
            for _ in 0..next(6) {
                let key = next(64);
                let bytes = [MIB / 4, MIB, 4 * MIB][next(3) as usize];
                let evicted = lru.insert(key, bytes);
                assert!(
                    evicted.iter().all(|k| !pins.contains(k)),
                    "frame {frame} evicted a pinned key"
                );
            }
            for key in pins.iter().filter(|k| lru.contains(k)) {
                assert!(lru.is_pinned(key));
            }
            let all_pinned = lru.entries.keys().all(|k| lru.is_pinned(k));
            assert!(
                lru.used() <= budget || all_pinned,
                "frame {frame}: over budget with unpinned entries"
            );
        }
    }
}
