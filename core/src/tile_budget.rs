//! Memory budget for decoded preview tiles: a byte-bounded LRU that protects
//! visible tiles, and the quality ladder that keeps them inside the budget.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use crate::map_camera::{Camera, Viewport};
use crate::tile_cover::{LevelPolicy, TileGrid, tile_level, worst_case_count};

/// Limit on atlas residency, charged at the decoded size of each tile.
pub const DECODED_BUDGET: usize = NATIVE_RAIL_BUDGET + PAN_RESERVE;
/// Keep small views at 24 MiB, growing only to fit larger covers plus room
/// for fallbacks and recently seen tiles when panning back.
const MIN_DECODED_BUDGET: usize = 24 << 20;
const PAN_RESERVE: usize = 6 << 20;
/// Ordinary visible cover, including the centre-out fallback.
pub const VISIBLE_BUDGET: usize = 101 << 20;
/// At the top of the ordinary ladder, leave 5 MiB for panning.
const STANDARD_BUDGET: usize = VISIBLE_BUDGET + (5 << 20);
/// Spend extra only to avoid stretching rail. A 6K screen needs up to
/// 104 MiB for rail, 12 MiB for a rendered base and 8.75 MiB per source.
pub const NATIVE_RAIL_BUDGET: usize = 134 << 20;
/// A large stack of sources alone must not trigger the extra allowance.
const COARSE_LAYERS_BUDGET: usize = 30 << 20;
/// How many levels up the planner looks for a fallback tile.
pub const MAX_ANCESTOR_DEPTH: u8 = 4;
/// Display scale from which a screen counts as high-DPI.
pub const HIDPI_SCALE: f32 = 1.5;
/// Bytes per decoded pixel (BGRA8).
const BYTES_PER_PIXEL: usize = 4;

/// Detail priority, independent of the order in which layers are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerPriority {
    Rail,
    Source,
    Base,
}

/// Pixels per logical pixel at integer zoom, before native-level clamping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Density {
    Sharp,
    Standard,
    Half,
    Quarter,
}

/// Steps of the quality ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rung {
    /// All layers sharp at the nearest level (high-DPI screens only).
    L0,
    /// All layers standard at the nearest level.
    L2,
    /// Layer-specific densities at floor levels.
    Floor {
        rail: Density,
        sources: Density,
        base: Density,
    },
    /// Half density, loaded centre-out until the budget is full.
    L4,
}

const fn floor(rail: Density, sources: Density, base: Density) -> Rung {
    Rung::Floor {
        rail,
        sources,
        base,
    }
}

/// What one visible layer costs, listed in draw order, bottom first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerDemand {
    pub grid: TileGrid,
    /// Pixel width of an `@2x` tile. Without one, use the next native level.
    pub sharp_px: Option<u32>,
    pub standard_px: u32,
    pub priority: LayerPriority,
}

/// The same sampling decision drives the budget, cover and tile requests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    pub grid: TileGrid,
    pub ratio: u8,
    pub tile_bytes: usize,
}

impl Rung {
    /// A higher native level doubles the density of a fixed-size raster
    /// without a second renderer. `tile_level` clamps to the source's limit.
    #[must_use]
    pub fn sampling(self, layer: LayerDemand) -> Sampling {
        let density = match self {
            Self::L0 => Density::Sharp,
            Self::L2 => Density::Standard,
            Self::L4 => Density::Half,
            Self::Floor {
                rail,
                sources,
                base,
            } => match layer.priority {
                LayerPriority::Rail => rail,
                LayerPriority::Source => sources,
                LayerPriority::Base => base,
            },
        };
        let mut grid = layer.grid;
        let (ratio, px) = if let (Density::Sharp, Some(px)) = (density, layer.sharp_px) {
            (2, px)
        } else {
            grid.logical_size *= match density {
                Density::Sharp => 0.5,
                Density::Standard => 1.0,
                Density::Half => 2.0,
                Density::Quarter => 4.0,
            };
            (1, layer.standard_px)
        };
        Sampling {
            grid,
            ratio,
            tile_bytes: px as usize * px as usize * BYTES_PER_PIXEL,
        }
    }

    #[must_use]
    pub fn level_policy(self) -> LevelPolicy {
        match self {
            Self::L0 | Self::L2 => LevelPolicy::Round,
            _ => LevelPolicy::Floor,
        }
    }

    /// Bound across all pan positions at this zoom. Pricing the actual tile
    /// span lets fractional zooms regain detail without switching levels when
    /// a single row or column comes into view.
    #[must_use]
    pub fn visible_bytes(self, camera: &Camera, vp: Viewport, demands: &[LayerDemand]) -> usize {
        let policy = self.level_policy();
        let world = camera.world_size();
        demands
            .iter()
            .map(|&layer| {
                let Sampling {
                    mut grid,
                    tile_bytes,
                    ..
                } = self.sampling(layer);
                let z = tile_level(camera.zoom, &grid, policy);
                grid.logical_size = world / f64::from(1u32 << z);
                worst_case_count(vp, &grid, LevelPolicy::Floor) * tile_bytes
            })
            .sum()
    }
}

/// Price rail first, then map sources, then the background. Try the base
/// at 2x and 4x stretch before lowering the sources, and restore as much
/// background detail as fits at each step. Sources share a density.
#[must_use]
pub fn choose_rung(camera: &Camera, vp: Viewport, scale: f32, demands: &[LayerDemand]) -> Rung {
    use Density::{Half, Quarter, Sharp, Standard};

    // Each floor row lists rail, sources, base in priority order.
    let ladder: &[Rung] = if is_hidpi(scale) {
        &[
            Rung::L0,
            floor(Sharp, Sharp, Sharp),
            floor(Sharp, Sharp, Standard),
            floor(Sharp, Sharp, Half),
            floor(Sharp, Standard, Standard),
            floor(Sharp, Standard, Half),
            floor(Sharp, Half, Half),
            Rung::L2,
            floor(Standard, Standard, Standard),
            floor(Standard, Standard, Half),
            floor(Standard, Half, Half),
            floor(Half, Half, Half),
        ]
    } else {
        &[
            Rung::L2,
            floor(Standard, Standard, Standard),
            floor(Standard, Standard, Half),
            floor(Standard, Standard, Quarter),
            floor(Standard, Half, Half),
            floor(Standard, Half, Quarter),
            floor(Standard, Quarter, Quarter),
            floor(Half, Half, Half),
            floor(Half, Half, Quarter),
            floor(Half, Quarter, Quarter),
            floor(Quarter, Quarter, Quarter),
        ]
    };
    let last_native = if is_hidpi(scale) {
        floor(Sharp, Half, Half)
    } else {
        floor(Standard, Quarter, Quarter)
    };
    ladder
        .iter()
        .copied()
        .find(|&rung| {
            let bytes = rung.visible_bytes(camera, vp, demands);
            if bytes <= VISIBLE_BUDGET {
                return true;
            }
            if rung != last_native || bytes > NATIVE_RAIL_BUDGET {
                return false;
            }
            demands
                .iter()
                .find(|layer| layer.priority == LayerPriority::Rail)
                .is_some_and(|rail| {
                    let rail_bytes = rung.visible_bytes(camera, vp, std::slice::from_ref(rail));
                    bytes - rail_bytes <= COARSE_LAYERS_BUDGET
                })
        })
        .unwrap_or(Rung::L4)
}

/// Size the store from the distinct tiles in this frame's cover. Wrapped
/// world copies count once and bounded sources only pay for tiles in view.
#[must_use]
pub fn decoded_budget(visible_bytes: usize) -> usize {
    let cap = if visible_bytes <= VISIBLE_BUDGET {
        STANDARD_BUDGET
    } else {
        DECODED_BUDGET
    };
    visible_bytes
        .saturating_add(PAN_RESERVE)
        .clamp(MIN_DECODED_BUDGET, cap)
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
    use Density::{Half, Quarter, Sharp, Standard};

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
            sharp_px: Some(512),
            standard_px: 256,
            priority: LayerPriority::Base,
        }
    }

    fn group() -> LayerDemand {
        LayerDemand {
            grid: grid(256.0, 22),
            sharp_px: None,
            standard_px: 256,
            priority: LayerPriority::Source,
        }
    }

    fn orm() -> LayerDemand {
        LayerDemand {
            grid: grid(512.0, 19),
            sharp_px: None,
            standard_px: 512,
            priority: LayerPriority::Rail,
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
        (Rung::L2, 47.0, Rung::L2, 74.0),
        (Rung::L0, 99.25, floor(Sharp, Standard, Standard), 70.0),
        (
            floor(Sharp, Sharp, Half),
            99.0,
            floor(Sharp, Standard, Half),
            99.5,
        ),
        (Rung::L2, 62.5, Rung::L2, 101.0),
        (
            floor(Sharp, Half, Half),
            89.0,
            floor(Sharp, Half, Half),
            101.0,
        ),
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
                let bytes = chosen.visible_bytes(&cam, vp, &demands);
                assert!(bytes <= VISIBLE_BUDGET);
                assert_eq!(mib(bytes), cost, "{name} with {groups} group(s)");
            }
        }
    }

    #[test]
    fn upper_rungs_match_the_memory_table_costs() {
        let demands = layers(1);
        let camera = camera(12.0);
        for (screen, all, priority) in [(1, 99.25, 73.0), (2, 148.0, 107.5)] {
            let (_, vp, _) = SCREENS[screen];
            assert_eq!(mib(Rung::L0.visible_bytes(&camera, vp, &demands)), all);
            assert_eq!(
                mib(floor(Sharp, Sharp, Standard).visible_bytes(&camera, vp, &demands)),
                priority
            );
        }
        let (_, vp, _) = SCREENS[0];
        let fractional = Camera {
            zoom: 12.5,
            ..camera
        };
        assert_eq!(mib(Rung::L2.visible_bytes(&fractional, vp, &demands)), 70.0);
    }

    #[test]
    fn sharp_tiles_use_a_real_ratio_or_the_next_native_level() {
        let carto = Rung::L0.sampling(base());
        let rail = Rung::L0.sampling(orm());
        assert_eq!((carto.ratio, rail.ratio), (2, 1));
        for layer in [carto, rail] {
            assert_eq!(layer.grid.logical_size, 256.0);
            assert_eq!(layer.tile_bytes, MIB);
            assert_eq!(tile_level(14.0, &layer.grid, LevelPolicy::Floor), 15);
        }
        assert_eq!(tile_level(19.0, &rail.grid, LevelPolicy::Floor), 19);
        assert_eq!(Rung::L0.sampling(group()).grid.logical_size, 128.0);
        let mixed = floor(Sharp, Standard, Half);
        assert_eq!(mixed.sampling(group()).grid.logical_size, 256.0);
        assert_eq!(mixed.sampling(orm()), rail);
        assert_eq!(mixed.sampling(base()).grid.logical_size, 512.0);
        assert_eq!(mixed.sampling(base()).ratio, 1);
    }

    #[test]
    fn zoom_regains_detail_before_the_next_integer_level() {
        let (_, vp, scale) = SCREENS[3];
        let demands = layers(4);
        assert_eq!(
            choose_rung(&camera(12.0), vp, scale, &demands),
            floor(Standard, Half, Half)
        );
        assert_eq!(
            choose_rung(&camera(12.9), vp, scale, &demands),
            floor(Standard, Standard, Standard)
        );
        assert_eq!(choose_rung(&camera(12.0), vp, scale, &layers(32)), Rung::L4);
        let (_, vp, scale) = SCREENS[1];
        assert_eq!(
            choose_rung(&camera(12.6), vp, scale, &layers(1)),
            floor(Sharp, Sharp, Sharp)
        );
        assert_eq!(choose_rung(&camera(12.99), vp, scale, &layers(1)), Rung::L0);
    }

    #[test]
    fn reduce_background_twice_before_sources_then_rail() {
        let vp = Viewport {
            width: 3840.0,
            height: 2160.0,
        };
        let cam = camera(14.0);
        let choose = |groups| choose_rung(&cam, vp, 1.0, &layers(groups));
        assert_eq!(choose(1), floor(Standard, Standard, Quarter));
        assert_eq!(choose(2), floor(Standard, Half, Half));
        assert_eq!(choose(3), floor(Standard, Half, Quarter));
        assert_eq!(choose(4), floor(Standard, Quarter, Quarter));
        assert_eq!(choose(9), floor(Half, Quarter, Quarter));
        assert_eq!(choose(16), floor(Quarter, Quarter, Quarter));
        assert_eq!(choose(18), Rung::L4);
        assert_eq!(choose(1).sampling(base()).grid.logical_size, 1024.0);
    }

    #[test]
    fn reserve_extra_atlas_space_only_to_keep_rail_native() {
        let camera = camera(14.0);
        let demands = layers(2);
        for (scale, width, height, expected) in [
            (1.0, 6016.0, 3384.0, floor(Standard, Quarter, Quarter)),
            (2.0, 3008.0, 1692.0, floor(Sharp, Half, Half)),
        ] {
            let vp = Viewport { width, height };
            let rung = choose_rung(&camera, vp, scale, &demands);
            assert_eq!(rung, expected);
            let bytes = rung.visible_bytes(&camera, vp, &demands);
            assert_eq!(mib(bytes), 130.25);
            assert_eq!(mib(decoded_budget(bytes)), 136.25);
            let more = layers(3);
            let oversize = choose_rung(&camera, vp, scale, &more);
            assert!(oversize.visible_bytes(&camera, vp, &more) <= VISIBLE_BUDGET);
        }
    }

    #[test]
    fn decoded_budget_grows_only_with_the_cover_and_is_capped() {
        assert_eq!(decoded_budget(0), 24 * MIB);
        assert_eq!(decoded_budget(30 * MIB), 36 * MIB);
        assert_eq!(decoded_budget(42 * MIB), 48 * MIB);
        assert_eq!(decoded_budget(100 * MIB), 106 * MIB);
        assert_eq!(decoded_budget(VISIBLE_BUDGET), 106 * MIB);
        assert_eq!(decoded_budget(NATIVE_RAIL_BUDGET), DECODED_BUDGET);
        assert_eq!(decoded_budget(150 * MIB), 140 * MIB);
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
