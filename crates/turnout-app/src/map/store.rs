//! Decoded tiles, bounded by bytes. The store holds the only long-lived
//! `Arc<RenderImage>` of each tile, so dropping one here is the whole eviction:
//! GPUI frees the atlas copy at the next effect flush once no frame paints it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;
use turnout_core::tile_budget::ByteLru;
use turnout_core::tile_cover::TileId;

use super::layer::LayerKey;
use super::source::{TileError, image_bytes};

/// Wait before asking again for a tile the ORM queue dropped (204). It doubles
/// with each drop in a row, up to [`EVICTED_RETRY_MAX`], so a busy server isn't
/// asked four times a second for every tile in view.
pub const EVICTED_RETRY: Duration = Duration::from_millis(250);
pub const EVICTED_RETRY_MAX: Duration = Duration::from_secs(4);
/// Waits before the retries of a failed tile. After the last one the tile
/// stays failed until it leaves the view or its layer's revision changes.
pub const FAILURE_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// One tile of one layer revision at one pixel ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub layer: LayerKey,
    pub revision: u64,
    pub ratio: u8,
    pub id: TileId,
}

/// How a fetch ended.
#[derive(Debug, Clone)]
pub enum Outcome {
    Ready(Arc<RenderImage>),
    Empty,
    Evicted,
    Failed(TileError),
}

#[derive(Debug, Clone)]
enum Slot {
    /// A request is in flight, after `failures` failed ones and `evictions`
    /// dropped ones in a row.
    Pending {
        failures: u8,
        evictions: u8,
    },
    Ready(Arc<RenderImage>),
    Empty,
    Retry {
        at: Instant,
        failures: u8,
        evictions: u8,
    },
    Failed,
}

pub struct TileStore {
    slots: HashMap<TileKey, Slot>,
    lru: ByteLru<TileKey>,
}

impl TileStore {
    #[must_use]
    pub fn new(budget: usize) -> Self {
        Self {
            slots: HashMap::new(),
            lru: ByteLru::new(budget),
        }
    }

    /// The decoded image of `key`.
    #[must_use]
    pub fn image(&self, key: &TileKey) -> Option<&Arc<RenderImage>> {
        match self.slots.get(key) {
            Some(Slot::Ready(image)) => Some(image),
            _ => None,
        }
    }

    /// Whether `key` should be fetched now: never asked for, or its retry is due.
    #[must_use]
    pub fn needs_fetch(&self, key: &TileKey, now: Instant) -> bool {
        match self.slots.get(key) {
            None => true,
            Some(Slot::Retry { at, .. }) => *at <= now,
            Some(_) => false,
        }
    }

    /// Whether a request for `key` is in flight.
    #[must_use]
    pub fn is_pending(&self, key: &TileKey) -> bool {
        matches!(self.slots.get(key), Some(Slot::Pending { .. }))
    }

    /// The earliest retry still waiting, to wake the map for it.
    #[must_use]
    pub fn next_retry(&self) -> Option<Instant> {
        self.slots
            .values()
            .filter_map(|slot| match slot {
                Slot::Retry { at, .. } => Some(*at),
                _ => None,
            })
            .min()
    }

    /// Records that a request for `key` was sent.
    pub fn mark_pending(&mut self, key: TileKey) {
        let (failures, evictions) = match self.slots.get(&key) {
            Some(Slot::Retry {
                failures,
                evictions,
                ..
            }) => (*failures, *evictions),
            _ => (0, 0),
        };
        self.slots.insert(
            key,
            Slot::Pending {
                failures,
                evictions,
            },
        );
    }

    /// Records how a fetch of `key` ended. Ignored if the key is no longer
    /// pending (it left the view and was cancelled).
    pub fn finish(&mut self, key: TileKey, outcome: Outcome, now: Instant) {
        let Some(&Slot::Pending {
            failures,
            evictions,
        }) = self.slots.get(&key)
        else {
            return;
        };
        let slot = match outcome {
            Outcome::Ready(image) => {
                let bytes = image_bytes(&image);
                self.slots.insert(key, Slot::Ready(image));
                let evicted = self.lru.insert(key, bytes);
                self.drop_keys(&evicted);
                return;
            }
            Outcome::Empty => Slot::Empty,
            Outcome::Evicted => Slot::Retry {
                at: now + evicted_wait(evictions),
                failures,
                evictions: evictions.saturating_add(1),
            },
            Outcome::Failed(error) if error.retryable() => FAILURE_BACKOFF
                .get(usize::from(failures))
                .map_or(Slot::Failed, |wait| Slot::Retry {
                    at: now + *wait,
                    failures: failures + 1,
                    evictions: 0,
                }),
            Outcome::Failed(_) => Slot::Failed,
        };
        self.slots.insert(key, slot);
    }

    /// Pin exact tiles. Keep painted fallbacks ahead of offscreen tiles in the
    /// LRU, but let arrivals displace them: four children can otherwise pin
    /// all the space needed by their parent after a resize or zoom change.
    pub fn pin_frame(&mut self, painted: &[TileKey], wanted: &HashSet<TileKey>, budget: usize) {
        for key in painted {
            if !wanted.contains(key) {
                self.lru.touch(key);
            }
        }
        let exact = painted.iter().copied().filter(|key| wanted.contains(key));
        let evicted = self.lru.pin_frame(exact);
        self.drop_keys(&evicted);
        let evicted = self.lru.set_budget(budget);
        self.drop_keys(&evicted);
    }

    /// Forgets every tile that is not decoded and not in `wanted`: pending
    /// fetches, empty answers and failures out of view. Returns the pending
    /// keys dropped, whose requests the caller cancels.
    pub fn retain_wanted(&mut self, wanted: &HashSet<TileKey>) -> Vec<TileKey> {
        let mut cancelled = Vec::new();
        self.slots.retain(|key, slot| {
            if matches!(slot, Slot::Ready(_)) || wanted.contains(key) {
                return true;
            }
            if matches!(slot, Slot::Pending { .. }) {
                cancelled.push(*key);
            }
            false
        });
        cancelled
    }

    /// Drops every tile of `layer` whose revision is not in `keep`, returning
    /// the keys dropped.
    pub fn drop_revisions(&mut self, layer: LayerKey, keep: &[u64]) -> Vec<TileKey> {
        let stale: Vec<TileKey> = self
            .slots
            .keys()
            .filter(|k| k.layer == layer && !keep.contains(&k.revision))
            .copied()
            .collect();
        self.drop_keys(&stale);
        stale
    }

    /// Drops one tile.
    pub fn remove(&mut self, key: &TileKey) {
        self.drop_keys(std::slice::from_ref(key));
    }

    /// Decoded bytes held.
    #[must_use]
    pub fn used(&self) -> usize {
        self.lru.used()
    }

    /// Number of decoded tiles held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    fn drop_keys(&mut self, keys: &[TileKey]) {
        for key in keys {
            self.slots.remove(key);
            self.lru.remove(key);
        }
    }
}

/// The wait before asking again for a tile dropped `evictions` times in a row
/// before this drop.
fn evicted_wait(evictions: u8) -> Duration {
    let factor = 1u32.checked_shl(u32::from(evictions)).unwrap_or(u32::MAX);
    EVICTED_RETRY.saturating_mul(factor).min(EVICTED_RETRY_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::source::decode;

    fn key(x: u32) -> TileKey {
        TileKey {
            layer: LayerKey::Orm,
            revision: 0,
            ratio: 1,
            id: TileId { z: 10, x, y: 0 },
        }
    }

    fn tile(size: u32) -> Arc<RenderImage> {
        let image = image::RgbaImage::from_pixel(size, size, image::Rgba([9, 9, 9, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode png");
        decode(&png.into_inner()).expect("decode")
    }

    #[test]
    fn a_ready_tile_is_held_until_evicted() {
        let mut store = TileStore::new(2 * 16 * 16 * 4);
        let now = Instant::now();
        for x in 0..3 {
            store.mark_pending(key(x));
            store.finish(key(x), Outcome::Ready(tile(16)), now);
        }
        assert!(store.image(&key(0)).is_none(), "oldest tile evicted");
        assert!(store.image(&key(2)).is_some());
        assert!(store.used() <= 2 * 16 * 16 * 4);
        assert!(store.needs_fetch(&key(0), now));
    }

    #[test]
    fn shrinking_evicts_offscreen_then_fallback_before_exact_tiles() {
        let bytes = 16 * 16 * 4;
        let mut store = TileStore::new(3 * bytes);
        let now = Instant::now();
        let (exact, fallback, offscreen, arrival) = (key(0), key(1), key(2), key(3));
        for k in [exact, fallback, offscreen] {
            store.mark_pending(k);
            store.finish(k, Outcome::Ready(tile(16)), now);
        }
        store.pin_frame(
            &[exact, fallback],
            &HashSet::from([exact, arrival]),
            2 * bytes,
        );
        assert!(store.image(&offscreen).is_none());
        assert!(store.image(&fallback).is_some());
        store.mark_pending(arrival);
        store.finish(arrival, Outcome::Ready(tile(16)), now);
        assert!(store.image(&fallback).is_none());
        assert!(store.image(&arrival).is_some());
        assert!(store.image(&exact).is_some());
        assert_eq!(store.used(), 2 * bytes);
    }

    #[test]
    fn evicted_images_are_released() {
        let mut store = TileStore::new(16 * 16 * 4);
        let now = Instant::now();
        let first = tile(16);
        let weak = Arc::downgrade(&first);
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Ready(first), now);
        store.mark_pending(key(1));
        store.finish(key(1), Outcome::Ready(tile(16)), now);
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn a_204_is_retried_after_a_short_wait() {
        let mut store = TileStore::new(1 << 20);
        let now = Instant::now();
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Evicted, now);
        assert!(!store.needs_fetch(&key(0), now));
        assert!(store.needs_fetch(&key(0), now + EVICTED_RETRY));
        assert_eq!(store.next_retry(), Some(now + EVICTED_RETRY));
    }

    #[test]
    fn repeated_204s_back_off_up_to_a_cap() {
        let mut store = TileStore::new(1 << 20);
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..7 {
            store.mark_pending(key(0));
            store.finish(key(0), Outcome::Evicted, now);
            let at = store.next_retry().expect("retry scheduled");
            waits.push(at - now);
            now = at;
        }
        let ms: Vec<u128> = waits.iter().map(Duration::as_millis).collect();
        assert_eq!(ms, [250, 500, 1000, 2000, 4000, 4000, 4000]);
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Ready(tile(4)), now);
        store.remove(&key(0));
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Evicted, now);
        assert_eq!(
            store.next_retry(),
            Some(now + EVICTED_RETRY),
            "a fresh request starts over"
        );
    }

    #[test]
    fn server_errors_back_off_then_fail() {
        let mut store = TileStore::new(1 << 20);
        let mut now = Instant::now();
        for wait in FAILURE_BACKOFF {
            store.mark_pending(key(0));
            store.finish(key(0), Outcome::Failed(TileError::Status(500)), now);
            assert!(!store.needs_fetch(&key(0), now + wait / 2));
            now += wait;
            assert!(store.needs_fetch(&key(0), now));
        }
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Failed(TileError::Status(500)), now);
        assert!(!store.needs_fetch(&key(0), now + Duration::from_secs(3600)));
        assert_eq!(store.retain_wanted(&HashSet::new()), Vec::<TileKey>::new());
        assert!(
            store.needs_fetch(&key(0), now),
            "out of view, it is forgotten"
        );
    }

    #[test]
    fn a_404_is_remembered_while_in_view() {
        let mut store = TileStore::new(1 << 20);
        let now = Instant::now();
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Empty, now);
        assert!(!store.needs_fetch(&key(0), now));
        store.retain_wanted(&HashSet::from([key(0)]));
        assert!(!store.needs_fetch(&key(0), now));
    }

    #[test]
    fn pending_tiles_out_of_view_are_cancelled_and_late_answers_ignored() {
        let mut store = TileStore::new(1 << 20);
        let now = Instant::now();
        store.mark_pending(key(0));
        store.mark_pending(key(1));
        let cancelled = store.retain_wanted(&HashSet::from([key(1)]));
        assert_eq!(cancelled, vec![key(0)]);
        store.finish(key(0), Outcome::Ready(tile(4)), now);
        assert!(store.image(&key(0)).is_none());
        assert!(store.is_pending(&key(1)));
    }

    #[test]
    fn dropping_old_revisions_keeps_the_current_one() {
        let mut store = TileStore::new(1 << 20);
        let now = Instant::now();
        let old = key(0);
        let new = TileKey { revision: 1, ..old };
        for k in [old, new] {
            store.mark_pending(k);
            store.finish(k, Outcome::Ready(tile(4)), now);
        }
        assert_eq!(store.drop_revisions(LayerKey::Orm, &[1]), vec![old]);
        assert!(store.image(&new).is_some());
        assert_eq!(store.len(), 1);
    }
}
