//! Shared scaffolding for the app's local HTTP tile servers: port bind + retry,
//! graceful shutdown, an LRU-cache helper, a reqwest factory, and the
//! poison-recovery lock extension. Each server keeps its own request-handling
//! (raster compositing, MVT encoding, native rendering, resampling) and layers it
//! on top of these primitives.

use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use axum::body::Bytes;
use lru::LruCache;
use tokio::net::TcpListener;
use tokio::sync::watch;

/// User-Agent for every outbound HTTP request the app makes.
pub const USER_AGENT: &str =
    concat!("Turnout/", env!("CARGO_PKG_VERSION"), " (+https://github.com/SuperManifolds/Turnout)");

/// Connection-establishment timeout shared by every outbound client. Separate
/// from the per-request timeout so a dead host fails fast rather than hanging
/// for the full request budget.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Retry policy for the shared tile-fetch helper: attempt counts and the
/// exponential-backoff bounds applied to transient failures.
const MAX_RETRIES: u32 = 5;
const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);
/// Fallback pause when a `429`/`503` response omits a parseable `Retry-After`.
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(5);
/// Fixed-port bind policy shared by every local server: how many times the port
/// is tried and how long apart. A server that just stopped can hold its port for
/// a moment, so a few quick retries cover a restart.
const BIND_ATTEMPTS: u32 = 10;
const BIND_RETRY_DELAY: Duration = Duration::from_millis(50);

/// Recover a poisoned lock guard instead of panicking: a worker that panicked
/// mid-update must not wedge every later request, so we take the (possibly stale)
/// guard and carry on.
pub trait UnpoisonExt<T> {
    fn unpoison(self) -> T;
}

impl<'a, T> UnpoisonExt<MutexGuard<'a, T>> for Result<MutexGuard<'a, T>, PoisonError<MutexGuard<'a, T>>> {
    fn unpoison(self) -> MutexGuard<'a, T> {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

impl<'a, T> UnpoisonExt<RwLockReadGuard<'a, T>>
    for Result<RwLockReadGuard<'a, T>, PoisonError<RwLockReadGuard<'a, T>>>
{
    fn unpoison(self) -> RwLockReadGuard<'a, T> {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

impl<'a, T> UnpoisonExt<RwLockWriteGuard<'a, T>>
    for Result<RwLockWriteGuard<'a, T>, PoisonError<RwLockWriteGuard<'a, T>>>
{
    fn unpoison(self) -> RwLockWriteGuard<'a, T> {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

/// A fixed port that stayed unavailable through every bind attempt.
#[derive(Debug)]
pub struct BindError {
    pub port: u16,
    pub source: std::io::Error,
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let port = self.port;
        if self.source.kind() == std::io::ErrorKind::AddrInUse {
            write!(
                f,
                "port {port} is already in use by another program, so its tile URLs can't be served"
            )
        } else {
            write!(f, "could not listen on port {port}: {}", self.source)
        }
    }
}

impl std::error::Error for BindError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Bind `127.0.0.1:port`, retrying briefly (a just-stopped server can hold the
/// port for a moment). When the port stays taken this fails with the reason,
/// logged at error, and never binds another port: NIMBY Rails saves each URL
/// with its port once, so a server on a different port would silently break
/// every saved URL. The `SO_REUSEADDR` reclaim below and the single-instance
/// guard in `main` keep the port ours in the normal case.
pub async fn bind_with_retry(port: u16) -> Result<TcpListener, BindError> {
    let mut attempt = 1;
    loop {
        match bind_reusable(port) {
            Ok(listener) => return Ok(listener),
            Err(source) if attempt >= BIND_ATTEMPTS => {
                let error = BindError { port, source };
                tracing::error!("{error}");
                return Err(error);
            }
            Err(_) => {}
        }
        attempt += 1;
        tokio::time::sleep(BIND_RETRY_DELAY).await;
    }
}

/// Bind the fixed port with `SO_REUSEADDR` so a just-restarted server reclaims it
/// even while a prior client connection lingers in `TIME_WAIT`, which would
/// otherwise fail the bind and leave NIMBY Rails' saved URL unserved.
/// Unix-only: on Windows `SO_REUSEADDR` lets an unrelated socket steal the port,
/// and Windows frees a closed listener's port promptly anyway (the single-instance
/// guard covers the duplicate-launch case there).
fn bind_reusable(port: u16) -> std::io::Result<TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(std::net::SocketAddr::from(([127, 0, 0, 1], port)))?;
    socket.listen(1024)
}

/// A `Mutex<LruCache>` of the given capacity.
#[must_use]
pub fn lru_cache<K: Hash + Eq, V>(capacity: usize) -> Mutex<LruCache<K, V>> {
    Mutex::new(LruCache::new(NonZeroUsize::new(capacity).expect("nonzero cache capacity")))
}

/// A hash-striped LRU cache of encoded tile bytes, shared by the local tile
/// servers. `stripes == 1` is a plain single-lock cache; a higher stripe count
/// spreads lock contention for a high-throughput server (a key always maps to one
/// stripe, so no op ever holds two stripe locks). Values are [`Bytes`] so a get or
/// put shares the buffer by refcount instead of copying the tile.
pub struct TileCache<K> {
    stripes: Vec<Mutex<Stripe<K>>>,
}

/// One shard of a [`TileCache`]: its tiles, their summed length, and the most
/// bytes it keeps before evicting the least recently used.
struct Stripe<K> {
    tiles: LruCache<K, Bytes>,
    bytes: usize,
    max_bytes: usize,
}

impl<K: Hash + Eq> Stripe<K> {
    fn put(&mut self, key: K, value: Bytes) {
        self.bytes += value.len();
        if let Some((_, old)) = self.tiles.push(key, value) {
            self.bytes -= old.len();
        }
        while self.bytes > self.max_bytes {
            let Some((_, old)) = self.tiles.pop_lru() else {
                break;
            };
            self.bytes -= old.len();
        }
    }

    fn clear(&mut self) {
        self.tiles.clear();
        self.bytes = 0;
    }
}

impl<K: Hash + Eq> TileCache<K> {
    /// A cache holding up to `total_capacity` tiles, split evenly across `stripes`
    /// independently-locked shards (at least one).
    #[must_use]
    pub fn new(total_capacity: usize, stripes: usize) -> Self {
        let stripes = stripes.max(1);
        let per_stripe = (total_capacity / stripes).max(1);
        let cap = NonZeroUsize::new(per_stripe).expect("nonzero cache capacity");
        Self::from_stripes(stripes, || Stripe {
            tiles: LruCache::new(cap),
            bytes: 0,
            max_bytes: usize::MAX,
        })
    }

    /// A cache holding up to `max_bytes` of tile bytes, whatever their count, split
    /// evenly across `stripes` independently-locked shards (at least one).
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize, stripes: usize) -> Self {
        let stripes = stripes.max(1);
        let per_stripe = max_bytes / stripes;
        Self::from_stripes(stripes, || Stripe {
            tiles: LruCache::unbounded(),
            bytes: 0,
            max_bytes: per_stripe,
        })
    }

    fn from_stripes(stripes: usize, stripe: impl Fn() -> Stripe<K>) -> Self {
        Self {
            stripes: (0..stripes).map(|_| Mutex::new(stripe())).collect(),
        }
    }

    /// The summed length of every cached tile.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.stripes
            .iter()
            .map(|stripe| stripe.lock().unpoison().bytes)
            .sum()
    }

    fn stripe(&self, key: &K) -> &Mutex<Stripe<K>> {
        if self.stripes.len() == 1 {
            return &self.stripes[0];
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        &self.stripes[(hasher.finish() as usize) % self.stripes.len()]
    }

    pub fn get(&self, key: &K) -> Option<Bytes> {
        self.stripe(key).lock().unpoison().tiles.get(key).cloned()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.stripe(key).lock().unpoison().tiles.contains(key)
    }

    pub fn put(&self, key: K, value: Bytes) {
        self.stripe(&key).lock().unpoison().put(key, value);
    }

    /// Insert only if `keep()` — evaluated while the stripe lock is held — returns
    /// true. Lets a caller gate the insert on state (e.g. a generation counter)
    /// that a concurrent [`clear`](Self::clear) also mutates under the same lock,
    /// so a stale tile can't survive the clear.
    pub fn put_if(&self, key: K, value: Bytes, keep: impl FnOnce() -> bool) {
        let stripe = self.stripe(&key);
        let mut guard = stripe.lock().unpoison();
        if keep() {
            guard.put(key, value);
        }
    }

    pub fn clear(&self) {
        for stripe in &self.stripes {
            stripe.lock().unpoison().clear();
        }
    }
}

/// A reqwest client with the app User-Agent, the shared [`CONNECT_TIMEOUT`], and
/// the given per-request timeout. Servers needing extra knobs (pool size, HTTP
/// version) build their own with [`USER_AGENT`] and [`CONNECT_TIMEOUT`].
pub fn http_client(timeout: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .build()
}

/// Why a [`send_with_retry`] call gave up. Callers map these to their own
/// domain: `NotFound` typically means "no such tile" (skip, don't retry),
/// `Throttled` means the server kept returning `429` past the retry budget,
/// `Forbidden` is a `403` (an expired/rejected credential — retrying won't help,
/// so it short-circuits and the caller may re-auth), and `Failed` covers
/// exhausted transient errors and other non-retryable responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    NotFound,
    Forbidden,
    Throttled,
    Failed,
}

/// Parse a `Retry-After` header expressed in delta-seconds (the form tile
/// servers use). HTTP-date values are not supported and yield `None`.
fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Send a request with the shared retry policy and return the successful
/// response for the caller to read. `build` is invoked once per attempt so
/// query parameters and headers are reapplied on retry. Transient network
/// errors and non-success responses back off exponentially; `404` short-circuits
/// to [`FetchError::NotFound`]; `429` honors `Retry-After` and, once the budget
/// is spent, resolves to [`FetchError::Throttled`].
pub async fn send_with_retry<F>(build: F) -> Result<reqwest::Response, FetchError>
where
    F: Fn() -> reqwest::RequestBuilder,
{
    let response = response_with_retry(build).await?;
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(FetchError::Failed)
    }
}

/// Like [`send_with_retry`], but retains the last HTTP error response for
/// callers that can read a service exception. The special 403, 404 and 429
/// outcomes still carry their own retry and recovery semantics.
pub(crate) async fn response_with_retry<F>(build: F) -> Result<reqwest::Response, FetchError>
where
    F: Fn() -> reqwest::RequestBuilder,
{
    let mut delay = INITIAL_RETRY_DELAY;
    for attempt in 0..=MAX_RETRIES {
        match build().send().await {
            Ok(resp) if resp.status().is_success() => return Ok(resp),
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
                return Err(FetchError::NotFound);
            }
            // A 403 won't succeed on retry (expired/rejected credential); short-
            // circuit so the caller can re-authenticate instead of hammering.
            Ok(resp) if resp.status() == reqwest::StatusCode::FORBIDDEN => {
                return Err(FetchError::Forbidden);
            }
            Ok(resp) if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                if attempt == MAX_RETRIES {
                    return Err(FetchError::Throttled);
                }
                let wait = parse_retry_after(resp.headers()).unwrap_or(DEFAULT_RETRY_AFTER);
                tokio::time::sleep(wait).await;
            }
            _ if attempt < MAX_RETRIES => {
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            }
            Ok(resp) => return Ok(resp),
            Err(_) => return Err(FetchError::Failed),
        }
    }
    Err(FetchError::Failed)
}

/// A running local tile server: its bound port and a graceful-shutdown signal.
pub struct ServerHandle {
    pub port: u16,
    shutdown_tx: watch::Sender<bool>,
}

impl ServerHandle {
    /// Signal the server to stop accepting connections and drain in-flight ones.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Spawn `axum::serve` with graceful shutdown on the current tokio runtime and
/// return the shutdown sender. For servers that build their own handle type.
/// A silently-dead accept loop looks like a hang, so an unexpected exit is logged.
pub fn spawn_with_shutdown(listener: TcpListener, app: axum::Router) -> watch::Sender<bool> {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.changed().await;
            })
            .await
        {
            tracing::error!("tile-server accept loop exited: {e}");
        }
    });
    shutdown_tx
}

/// Spawn a server on the current runtime and wrap it in the shared [`ServerHandle`].
pub fn spawn_server(listener: TcpListener, app: axum::Router) -> ServerHandle {
    let port = listener.local_addr().map_or(0, |a| a.port());
    let shutdown_tx = spawn_with_shutdown(listener, app);
    ServerHandle { port, shutdown_tx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    #[test]
    fn parse_retry_after_reads_delta_seconds() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("12"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(12)));
    }

    #[test]
    fn parse_retry_after_ignores_http_dates_and_missing() {
        assert_eq!(parse_retry_after(&HeaderMap::new()), None);
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("Wed, 21 Oct 2025 07:28:00 GMT"));
        assert_eq!(parse_retry_after(&headers), None);
    }

    fn tile(len: usize) -> Bytes {
        Bytes::from(vec![0u8; len])
    }

    #[test]
    fn a_byte_bounded_cache_evicts_the_least_recently_used_past_its_budget() {
        let cache = TileCache::with_max_bytes(300, 1);
        cache.put(1, tile(100));
        cache.put(2, tile(100));
        cache.put(3, tile(100));
        assert!(cache.get(&1).is_some(), "touch 1 so 2 is the oldest");
        cache.put(4, tile(100));
        assert_eq!(cache.bytes(), 300);
        assert!(!cache.contains(&2));
        assert!([1, 3, 4].iter().all(|key| cache.contains(key)));
        cache.put(5, tile(250));
        assert_eq!(
            cache.bytes(),
            250,
            "a big tile pushes out as many as it needs"
        );
        assert!(cache.contains(&5));
    }

    #[test]
    fn replacing_a_tile_counts_only_the_new_bytes() {
        let cache = TileCache::with_max_bytes(1000, 1);
        cache.put(1, tile(100));
        cache.put(1, tile(40));
        assert_eq!(cache.bytes(), 40);
        cache.put_if(1, tile(70), || true);
        assert_eq!(cache.bytes(), 70);
        cache.put_if(2, tile(70), || false);
        assert_eq!(cache.bytes(), 70, "a skipped insert adds nothing");
        cache.clear();
        assert_eq!(cache.bytes(), 0);
        assert!(!cache.contains(&1));
    }

    #[test]
    fn a_byte_budget_is_split_across_stripes() {
        let cache = TileCache::with_max_bytes(800, 8);
        for key in 0..64 {
            cache.put(key, tile(50));
        }
        assert!(cache.bytes() <= 800, "{} bytes", cache.bytes());
    }

    #[test]
    fn a_count_bounded_cache_keeps_its_entry_count() {
        let cache = TileCache::new(2, 1);
        cache.put(1, tile(10));
        cache.put(2, tile(20));
        cache.put(3, tile(30));
        assert!(!cache.contains(&1));
        assert_eq!(cache.bytes(), 50, "the evicted tile's bytes leave with it");
    }

    /// Records each event's level and message.
    #[derive(Clone, Default)]
    struct CapturedEvents(std::sync::Arc<Mutex<Vec<(tracing::Level, String)>>>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CapturedEvents {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut message = String::new();
            event.record(
                &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    if field.name() == "message" {
                        message = format!("{value:?}");
                    }
                },
            );
            self.0
                .lock()
                .unpoison()
                .push((*event.metadata().level(), message));
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    }

    fn hold_a_port() -> (std::net::TcpListener, u16) {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let port = holder.local_addr().expect("local addr").port();
        (holder, port)
    }

    #[test]
    fn a_held_port_fails_loudly_and_is_never_swapped_for_another() {
        use tracing_subscriber::layer::SubscriberExt;

        let (holder, port) = hold_a_port();
        let events = CapturedEvents::default();
        let capture = tracing::Dispatch::new(tracing_subscriber::registry().with(events.clone()));
        // With one live dispatcher, tracing caches a callsite's interest from
        // whichever thread reaches it first, so another test hitting the same
        // log line without a subscriber would switch it off for this one. A
        // second live dispatcher makes tracing combine every dispatcher's interest.
        let _second = tracing::Dispatch::new(tracing_subscriber::registry());
        let result = tracing::dispatcher::with_default(&capture, || {
            runtime().block_on(bind_with_retry(port))
        });

        let error = result.expect_err("the bind fails instead of moving to another port");
        assert_eq!(error.port, port);
        assert_eq!(error.source.kind(), std::io::ErrorKind::AddrInUse);
        assert!(
            error
                .to_string()
                .contains(&format!("port {port} is already in use")),
            "{error}"
        );
        let logged = events.0.lock().unpoison().clone();
        assert_eq!(
            logged,
            vec![(tracing::Level::ERROR, error.to_string())],
            "one error-level report"
        );
        drop(holder);
    }

    #[test]
    fn a_port_freed_while_retrying_is_bound() {
        let (holder, port) = hold_a_port();
        runtime().block_on(async move {
            let mut bind = std::pin::pin!(bind_with_retry(port));
            assert!(
                futures::poll!(bind.as_mut()).is_pending(),
                "the first attempt finds the port taken"
            );
            drop(holder);
            let listener = bind.await.expect("the retry binds the freed port");
            assert_eq!(listener.local_addr().expect("local addr").port(), port);
        });
    }
}
