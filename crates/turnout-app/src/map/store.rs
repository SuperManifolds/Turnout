//! Each tile owns a GPUI atlas identity and its encoded source for recovery.
//! The LRU charges full BGRA size even after the CPU upload buffer is gone.
//! Dropping a tile also cancels any recovery and lets GPUI reap the upload.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{RenderImage, Task, UploadedImage};
use tokio::sync::OwnedSemaphorePermit;
use turnout_core::tile_budget::ByteLru;
use turnout_core::tile_cover::TileId;

use super::layer::LayerKey;
use super::source::{MIN_TILE_CHARGE, TileError, image_bytes};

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

/// The permit follows the pixels from the worker through the last sprite of
/// their first frame, including repeated draws of a shared ancestor.
pub(super) type Upload = (Arc<RenderImage>, OwnedSemaphorePermit);

pub(super) struct Tile {
    pub image: Arc<UploadedImage>,
    pub encoded: Arc<[u8]>,
    pub upload: Option<Arc<Upload>>,
    pub restoring: Option<Task<()>>,
}

/// How a fetch ended.
pub(super) enum Outcome {
    Ready(Arc<[u8]>, Upload),
    Empty,
    Evicted,
    Failed(TileError),
}

enum Slot {
    /// A request is in flight, after `failures` failed ones and `evictions`
    /// dropped ones in a row.
    Pending {
        failures: u8,
        evictions: u8,
    },
    Ready(Tile),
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

    pub(super) fn image(&self, key: &TileKey) -> Option<&Tile> {
        match self.slots.get(key) {
            Some(Slot::Ready(tile)) => Some(tile),
            _ => None,
        }
    }

    pub(super) fn image_mut(&mut self, key: &TileKey) -> Option<&mut Tile> {
        match self.slots.get_mut(key) {
            Some(Slot::Ready(tile)) => Some(tile),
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

    /// When a retry for this tile becomes due.
    #[must_use]
    pub fn retry_at(&self, key: &TileKey) -> Option<Instant> {
        match self.slots.get(key) {
            Some(Slot::Retry { at, .. }) => Some(*at),
            _ => None,
        }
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
    pub(super) fn finish(&mut self, key: TileKey, outcome: Outcome, now: Instant) {
        let Some(&Slot::Pending {
            failures,
            evictions,
        }) = self.slots.get(&key)
        else {
            return;
        };
        let slot = match outcome {
            Outcome::Ready(encoded, upload) => {
                let (pixels, _) = &upload;
                let bytes = image_bytes(pixels).max(MIN_TILE_CHARGE);
                let tile = Tile {
                    image: Arc::new(UploadedImage::new(pixels.size(0))),
                    encoded,
                    upload: Some(Arc::new(upload)),
                    restoring: None,
                };
                self.slots.insert(key, Slot::Ready(tile));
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
            if let Slot::Ready(tile) = slot {
                // The frame plan has taken its references. Unpainted uploads
                // must also release their permits when a pan hides them.
                tile.upload = None;
                return true;
            }
            if wanted.contains(key) {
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

    /// A corrupt recovery should neither spin nor displace a valid fallback.
    pub(super) fn fail_restore(&mut self, key: TileKey) {
        self.lru.remove(&key);
        self.slots.insert(key, Slot::Failed);
    }

    /// Drops one tile.
    pub fn remove(&mut self, key: &TileKey) {
        self.drop_keys(std::slice::from_ref(key));
    }

    /// BGRA bytes charged to the atlas budget.
    #[must_use]
    pub fn used(&self) -> usize {
        self.lru.used()
    }

    /// Number of resident tiles held.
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

    fn tile(size: u32) -> Outcome {
        let image = image::RgbaImage::from_pixel(size, size, image::Rgba([9, 9, 9, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode png");
        let bytes = png.into_inner();
        let pixels = decode(&bytes, size).expect("decode");
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .try_acquire_owned()
            .expect("permit");
        Outcome::Ready(bytes.into(), (pixels, permit))
    }

    #[test]
    fn a_ready_tile_is_held_until_evicted() {
        let mut store = TileStore::new(2 * 16 * 16 * 4);
        let now = Instant::now();
        for x in 0..3 {
            store.mark_pending(key(x));
            store.finish(key(x), tile(16), now);
        }
        assert!(store.image(&key(0)).is_none(), "oldest tile evicted");
        assert!(store.image(&key(2)).is_some());
        assert!(store.used() <= 2 * 16 * 16 * 4);
        assert!(store.needs_fetch(&key(0), now));
    }

    #[test]
    fn an_offscreen_arrival_releases_its_buffer_and_keeps_its_source() {
        let mut store = TileStore::new(256 * 256 * 4);
        let Outcome::Ready(encoded, upload) = tile(256) else {
            panic!("decoded fixture");
        };
        let pixels = Arc::downgrade(&upload.0);
        store.mark_pending(key(0));
        store.finish(
            key(0),
            Outcome::Ready(encoded.clone(), upload),
            Instant::now(),
        );
        store.retain_wanted(&HashSet::new());
        assert_eq!(pixels.strong_count(), 0);
        let entry = store.image(&key(0)).expect("still cached");
        assert!(Arc::ptr_eq(&entry.encoded, &encoded));
        assert_eq!(store.used(), 256 * 256 * 4);
    }

    #[test]
    fn shrinking_evicts_offscreen_then_fallback_before_exact_tiles() {
        let bytes = 16 * 16 * 4;
        let mut store = TileStore::new(3 * bytes);
        let now = Instant::now();
        let (exact, fallback, offscreen, arrival) = (key(0), key(1), key(2), key(3));
        for k in [exact, fallback, offscreen] {
            store.mark_pending(k);
            store.finish(k, tile(16), now);
        }
        store.pin_frame(
            &[exact, fallback],
            &HashSet::from([exact, arrival]),
            2 * bytes,
        );
        assert!(store.image(&offscreen).is_none());
        assert!(store.image(&fallback).is_some());
        store.mark_pending(arrival);
        store.finish(arrival, tile(16), now);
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
        store.mark_pending(key(0));
        store.finish(key(0), first, now);
        let weak = Arc::downgrade(&store.image(&key(0)).expect("first tile").image);
        store.mark_pending(key(1));
        store.finish(key(1), tile(16), now);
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
        assert_eq!(store.retry_at(&key(0)), Some(now + EVICTED_RETRY));
    }

    #[test]
    fn repeated_204s_back_off_up_to_a_cap() {
        let mut store = TileStore::new(1 << 20);
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..7 {
            store.mark_pending(key(0));
            store.finish(key(0), Outcome::Evicted, now);
            let at = store.retry_at(&key(0)).expect("retry scheduled");
            waits.push(at - now);
            now = at;
        }
        let ms: Vec<u128> = waits.iter().map(Duration::as_millis).collect();
        assert_eq!(ms, [250, 500, 1000, 2000, 4000, 4000, 4000]);
        store.mark_pending(key(0));
        store.finish(key(0), tile(4), now);
        store.remove(&key(0));
        store.mark_pending(key(0));
        store.finish(key(0), Outcome::Evicted, now);
        assert_eq!(
            store.retry_at(&key(0)),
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
        store.finish(key(0), tile(4), now);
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
            store.finish(k, tile(4), now);
        }
        assert_eq!(store.drop_revisions(LayerKey::Orm, &[1]), vec![old]);
        assert!(store.image(&new).is_some());
        assert_eq!(store.len(), 1);
    }
}
