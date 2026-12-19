//! The base map's disk cache: CARTO tiles in SQLite under
//! `<cache_dir>/turnout/basemap.db`, bounded by bytes. CARTO's terms allow a
//! device cache of at most 30 days, so a tile expires after
//! `min(max-age, 30 days)`. Watermark tiles and non-200 responses are never
//! stored.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

use super::basemap::is_watermark;
use super::source::MAX_TILE_BYTES;

/// Bytes of tile bodies the cache keeps.
pub const BASEMAP_CACHE_BYTES: u64 = 128 << 20;
/// The longest a tile is kept, from CARTO's terms.
pub const MAX_CACHE_AGE: Duration = Duration::from_hours(30 * 24);
const APP_DIR: &str = "turnout";
const FILE_NAME: &str = "basemap.db";
/// Rows removed per pruning query.
const PRUNE_BATCH: i64 = 64;
const HTTP_OK: u16 = 200;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tiles (
    url TEXT PRIMARY KEY,
    body BLOB NOT NULL,
    etag TEXT,
    expires INTEGER NOT NULL,
    used INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS tiles_used ON tiles (used);
";

/// A tile read from the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    pub body: Vec<u8>,
    pub etag: Option<String>,
    /// Whether it is still within its expiry. A stale tile with an `ETag` is
    /// revalidated.
    pub fresh: bool,
}

/// A response the cache may store.
#[derive(Debug, Clone, Copy)]
pub struct Response<'a> {
    pub status: u16,
    pub body: &'a [u8],
    pub etag: Option<&'a str>,
    pub max_age: Option<Duration>,
}

pub struct DiskTileCache {
    conn: Mutex<Connection>,
    max_bytes: u64,
    used_bytes: Mutex<u64>,
}

impl DiskTileCache {
    /// `<cache_dir>/turnout/basemap.db`.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        dirs_next::cache_dir().map(|dir| dir.join(APP_DIR).join(FILE_NAME))
    }

    /// Opens or creates the cache at `path`.
    pub fn open(path: &Path, max_bytes: u64) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            // A missing directory surfaces as the open error below.
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        let used: i64 = conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(body)), 0) FROM tiles",
            [],
            |r| r.get(0),
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            max_bytes,
            used_bytes: Mutex::new(u64::try_from(used).unwrap_or(0)),
        })
    }

    /// The cached tile for `url`, if any.
    pub fn get(&self, url: &str, now: SystemTime) -> rusqlite::Result<Option<Cached>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT body, etag, expires FROM tiles WHERE url = ?1 AND LENGTH(body) <= ?2",
                params![url, MAX_TILE_BYTES],
                |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((body, etag, expires)) = row else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE tiles SET used = ?2 WHERE url = ?1",
            params![url, seconds(now)],
        )?;
        Ok(Some(Cached {
            body,
            etag,
            fresh: seconds(now) < expires,
        }))
    }

    /// Stores successful tiles within the size limit, excluding watermarks.
    /// Returns whether it was stored.
    pub fn put(
        &self,
        url: &str,
        response: Response<'_>,
        now: SystemTime,
    ) -> rusqlite::Result<bool> {
        if response.status != HTTP_OK
            || response.body.len() > MAX_TILE_BYTES
            || is_watermark(response.body, response.etag)
        {
            return Ok(false);
        }
        let expires = seconds(now) + expiry(response.max_age).as_secs() as i64;
        let conn = self.lock();
        let old: Option<i64> = conn
            .query_row(
                "SELECT LENGTH(body) FROM tiles WHERE url = ?1",
                params![url],
                |r| r.get(0),
            )
            .optional()?;
        conn.execute(
            "INSERT OR REPLACE INTO tiles (url, body, etag, expires, used) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![url, response.body, response.etag, expires, seconds(now)],
        )?;
        let mut used = self.used();
        *used = *used + response.body.len() as u64 - old.map_or(0, |b| b as u64);
        let over = *used > self.max_bytes;
        drop(used);
        if over {
            self.prune(&conn)?;
        }
        Ok(true)
    }

    /// Extends a stale tile's expiry after the server answered 304.
    pub fn refresh(
        &self,
        url: &str,
        max_age: Option<Duration>,
        now: SystemTime,
    ) -> rusqlite::Result<()> {
        let expires = seconds(now) + expiry(max_age).as_secs() as i64;
        self.lock().execute(
            "UPDATE tiles SET expires = ?2, used = ?3 WHERE url = ?1",
            params![url, expires, seconds(now)],
        )?;
        Ok(())
    }

    /// Bytes of tile bodies stored.
    #[must_use]
    pub fn used_bytes(&self) -> u64 {
        *self.used()
    }

    /// Removes the least recently used tiles until the total fits.
    fn prune(&self, conn: &Connection) -> rusqlite::Result<()> {
        let mut select =
            conn.prepare("SELECT url, LENGTH(body) FROM tiles ORDER BY used ASC LIMIT ?1")?;
        while *self.used() > self.max_bytes {
            let victims: Vec<(String, i64)> = select
                .query_map(params![PRUNE_BATCH], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if victims.is_empty() {
                break;
            }
            for (url, len) in victims {
                if *self.used() <= self.max_bytes {
                    break;
                }
                conn.execute("DELETE FROM tiles WHERE url = ?1", params![url])?;
                let mut used = self.used();
                *used = used.saturating_sub(len as u64);
            }
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn used(&self) -> std::sync::MutexGuard<'_, u64> {
        self.used_bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// How long a tile with `max_age` may be kept: `min(max-age, 30 days)`, and
/// stale at once when the server gave none.
#[must_use]
pub fn expiry(max_age: Option<Duration>) -> Duration {
    max_age.unwrap_or_default().min(MAX_CACHE_AGE)
}

/// The `max-age` of a `Cache-Control` header value.
#[must_use]
pub fn max_age(cache_control: &str) -> Option<Duration> {
    cache_control
        .split(',')
        .find_map(|part| part.trim().strip_prefix("max-age="))
        .and_then(|secs| secs.trim().parse().ok())
        .map(Duration::from_secs)
}

fn seconds(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: &[u8] = include_bytes!("../../tests/fixtures/carto-watermark-light.png");
    const DARK: &[u8] = include_bytes!("../../tests/fixtures/carto-watermark-dark.png");
    const URL: &str = "https://a.basemaps.cartocdn.com/rastertiles/light_all/5/16/10.png?key=k";
    const DAY: Duration = Duration::from_hours(24);

    fn cache(max_bytes: u64) -> (tempfile::TempDir, DiskTileCache) {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = DiskTileCache::open(&dir.path().join("turnout/basemap.db"), max_bytes)
            .expect("open cache");
        (dir, cache)
    }

    fn ok(body: &[u8]) -> Response<'_> {
        Response {
            status: 200,
            body,
            etag: Some("\"t1\""),
            max_age: Some(DAY),
        }
    }

    #[test]
    fn the_watermark_tile_is_never_cached() {
        let (_dir, cache) = cache(BASEMAP_CACHE_BYTES);
        let now = SystemTime::now();
        for body in [LIGHT, DARK] {
            let response = Response {
                status: 200,
                body,
                etag: None,
                max_age: Some(MAX_CACHE_AGE),
            };
            assert!(!cache.put(URL, response, now).expect("put"));
        }
        let tagged = Response {
            etag: Some("\"wm-da89c20e77c1-light\""),
            ..ok(b"another body")
        };
        assert!(!cache.put(URL, tagged, now).expect("put"));
        assert_eq!(cache.get(URL, now).expect("get"), None);
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn oversized_tiles_are_ignored_even_when_already_on_disk() {
        let (_dir, cache) = cache(BASEMAP_CACHE_BYTES);
        let body = vec![0; MAX_TILE_BYTES + 1];
        assert!(!cache.put(URL, ok(&body), UNIX_EPOCH).expect("put"));
        cache
            .lock()
            .execute(
                "INSERT INTO tiles (url, body, expires, used) VALUES (?1, ?2, 1, 0)",
                params![URL, body],
            )
            .expect("insert pre-existing body");
        assert!(cache.get(URL, UNIX_EPOCH).expect("read").is_none());
    }

    #[test]
    fn non_200_responses_are_never_cached() {
        let (_dir, cache) = cache(BASEMAP_CACHE_BYTES);
        let now = SystemTime::now();
        for status in [204, 304, 401, 403, 404, 500] {
            let response = Response {
                status,
                ..ok(b"body")
            };
            assert!(!cache.put(URL, response, now).expect("put"));
        }
        assert_eq!(cache.get(URL, now).expect("get"), None);
    }

    #[test]
    fn tiles_expire_after_max_age_capped_at_30_days() {
        let (_dir, cache) = cache(BASEMAP_CACHE_BYTES);
        let now = SystemTime::now();
        assert!(cache.put(URL, ok(b"tile"), now).expect("put"));
        let hit = cache
            .get(URL, now + DAY - Duration::from_secs(1))
            .expect("get");
        assert_eq!(hit.map(|c| c.fresh), Some(true));
        let stale = cache
            .get(URL, now + DAY)
            .expect("get")
            .expect("still stored");
        assert!(!stale.fresh);
        assert_eq!(stale.etag.as_deref(), Some("\"t1\""));

        let long = Response {
            max_age: Some(Duration::from_hours(365 * 24)),
            ..ok(b"tile")
        };
        assert!(cache.put(URL, long, now).expect("put"));
        let at_cap = cache.get(URL, now + MAX_CACHE_AGE).expect("get");
        assert_eq!(at_cap.map(|c| c.fresh), Some(false));
        let before_cap = cache.get(URL, now + MAX_CACHE_AGE - DAY).expect("get");
        assert_eq!(before_cap.map(|c| c.fresh), Some(true));
    }

    #[test]
    fn a_revalidated_tile_is_fresh_again() {
        let (_dir, cache) = cache(BASEMAP_CACHE_BYTES);
        let now = SystemTime::now();
        cache.put(URL, ok(b"tile"), now).expect("put");
        let later = now + 2 * DAY;
        cache.refresh(URL, Some(DAY), later).expect("refresh");
        let hit = cache.get(URL, later).expect("get").expect("stored");
        assert!(hit.fresh);
        assert_eq!(hit.body, b"tile");
    }

    #[test]
    fn pruning_keeps_the_total_under_the_cap_dropping_the_oldest() {
        let (_dir, cache) = cache(10_000);
        let start = SystemTime::now();
        let body = vec![7u8; 3_000];
        for i in 0..5u64 {
            let url = format!("{URL}&n={i}");
            cache
                .put(&url, ok(&body), start + Duration::from_secs(i))
                .expect("put");
        }
        assert!(cache.used_bytes() <= 10_000);
        let now = start + Duration::from_secs(10);
        assert_eq!(cache.get(&format!("{URL}&n=0"), now).expect("get"), None);
        assert!(
            cache
                .get(&format!("{URL}&n=4"), now)
                .expect("get")
                .is_some()
        );
    }

    #[test]
    fn the_used_total_survives_a_reopen() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("basemap.db");
        let now = SystemTime::now();
        {
            let cache = DiskTileCache::open(&path, BASEMAP_CACHE_BYTES).expect("open");
            cache.put(URL, ok(b"twelve bytes"), now).expect("put");
        }
        let cache = DiskTileCache::open(&path, BASEMAP_CACHE_BYTES).expect("reopen");
        assert_eq!(cache.used_bytes(), 12);
    }

    #[test]
    fn max_age_is_read_from_cache_control() {
        assert_eq!(
            max_age("public, max-age=2592000, immutable"),
            Some(MAX_CACHE_AGE)
        );
        assert_eq!(max_age("no-cache"), None);
        assert_eq!(expiry(None), Duration::ZERO);
    }
}
