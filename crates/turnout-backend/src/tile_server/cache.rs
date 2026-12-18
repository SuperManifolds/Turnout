//! The cache of remote tiles every group server shares, as their servers sent
//! them (encoded PNG or JPEG), bounded by those bytes.

use axum::body::Bytes;
use lru::LruCache;

/// A tile in one layer: `(layer key, z, x, y)`, with the layer key from
/// [`layer_key`].
pub(super) type TileKey = (u64, u8, u32, u32);

/// A key for layer `layer_id` of the group server `server`, unique in the
/// process: layer ids are only unique within one server.
pub(super) fn layer_key(server: u32, layer_id: u32) -> u64 {
    (u64::from(server) << 32) | u64::from(layer_id)
}

/// Encoded tiles keyed by layer and position, dropped least recently used first
/// once their bytes pass the budget.
pub(super) struct RemoteCache {
    tiles: LruCache<TileKey, Bytes>,
    bytes: usize,
    max_bytes: usize,
}

impl RemoteCache {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            tiles: LruCache::unbounded(),
            bytes: 0,
            max_bytes,
        }
    }

    pub(super) fn get(&mut self, key: &TileKey) -> Option<&Bytes> {
        self.tiles.get(key)
    }

    /// Caches `tile`, then drops the least recently used tiles until the cache
    /// fits its budget. A tile bigger than the whole budget isn't cached.
    pub(super) fn put(&mut self, key: TileKey, tile: Bytes) {
        let size = tile.len();
        if size > self.max_bytes {
            self.remove(&key);
            return;
        }
        if let Some(old) = self.tiles.put(key, tile) {
            self.bytes -= old.len();
        }
        self.bytes += size;
        while self.bytes > self.max_bytes {
            let Some((_, evicted)) = self.tiles.pop_lru() else {
                break;
            };
            self.bytes -= evicted.len();
        }
    }

    /// Drops every tile of the layer with key `layer`.
    pub(super) fn evict_layer(&mut self, layer: u64) {
        let keys: Vec<TileKey> = self
            .tiles
            .iter()
            .filter(|((key, ..), _)| *key == layer)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            self.remove(&key);
        }
    }

    /// Drops the tile at `key`, if cached.
    pub(super) fn remove(&mut self, key: &TileKey) {
        if let Some(tile) = self.tiles.pop(key) {
            self.bytes -= tile.len();
        }
    }

    /// The bytes of every cached tile.
    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.tiles.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE_BYTES: usize = 1024;

    fn tile(bytes: usize) -> Bytes {
        Bytes::from(vec![0; bytes])
    }

    #[test]
    fn the_least_recently_used_tiles_go_once_the_budget_is_passed() {
        let mut cache = RemoteCache::new(3 * TILE_BYTES);
        for x in 0..3 {
            cache.put((1, 5, x, 0), tile(TILE_BYTES));
        }
        assert!(cache.get(&(1, 5, 0, 0)).is_some(), "touch the oldest");
        cache.put((1, 5, 3, 0), tile(TILE_BYTES));
        assert_eq!(cache.bytes(), 3 * TILE_BYTES);
        assert!(
            cache.get(&(1, 5, 1, 0)).is_none(),
            "the least recently used went"
        );
        assert!(cache.get(&(1, 5, 0, 0)).is_some());
        assert!(cache.get(&(1, 5, 3, 0)).is_some());
    }

    #[test]
    fn a_big_tile_evicts_as_many_as_it_needs() {
        let mut cache = RemoteCache::new(4 * TILE_BYTES);
        for x in 0..4 {
            cache.put((1, 5, x, 0), tile(TILE_BYTES));
        }
        cache.put((2, 5, 0, 0), tile(3 * TILE_BYTES));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), 4 * TILE_BYTES);
    }

    #[test]
    fn replacing_a_tile_counts_only_the_new_one() {
        let mut cache = RemoteCache::new(4 * TILE_BYTES);
        cache.put((1, 5, 0, 0), tile(TILE_BYTES));
        cache.put((1, 5, 0, 0), tile(2 * TILE_BYTES));
        assert_eq!(cache.bytes(), 2 * TILE_BYTES);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_tile_over_the_whole_budget_is_not_cached() {
        let mut cache = RemoteCache::new(TILE_BYTES);
        cache.put((1, 5, 0, 0), tile(TILE_BYTES / 2));
        cache.put((1, 5, 0, 0), tile(2 * TILE_BYTES));
        assert_eq!(cache.len(), 0, "the stale copy under that key goes too");
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn evicting_a_layer_frees_its_bytes_only() {
        let mut cache = RemoteCache::new(8 * TILE_BYTES);
        for x in 0..3 {
            cache.put((1, 5, x, 0), tile(TILE_BYTES));
            cache.put((2, 5, x, 0), tile(TILE_BYTES));
        }
        cache.evict_layer(1);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.bytes(), 3 * TILE_BYTES);
        assert!(cache.get(&(2, 5, 1, 0)).is_some());
    }

    #[test]
    fn the_same_layer_id_on_two_servers_is_two_layers() {
        let mut cache = RemoteCache::new(8 * TILE_BYTES);
        cache.put((layer_key(1, 0), 5, 0, 0), tile(TILE_BYTES));
        cache.put((layer_key(2, 0), 5, 0, 0), tile(TILE_BYTES));
        cache.evict_layer(layer_key(1, 0));
        assert!(cache.get(&(layer_key(1, 0), 5, 0, 0)).is_none());
        assert!(cache.get(&(layer_key(2, 0), 5, 0, 0)).is_some());
    }
}
