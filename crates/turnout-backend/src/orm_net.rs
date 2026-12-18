//! Shared network file source for the ORM render workers.
//!
//! Registered process-globally as mbgl's `Network` source so every renderer
//! fetches MVT tiles, glyphs, and sprites through one HTTP/1.1 connection pool
//! instead of six independent mbgl `OnlineFileSource` stacks. mbgl's resource
//! loader still consults the sqlite ambient cache first and forwards responses
//! into it, so cache behaviour is unchanged — only the network hop is shared.
//! Identical in-flight fetches are coalesced so neighbouring tile renders that
//! need the same vector tile trigger a single upstream request.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use futures::future::{FutureExt, RemoteHandle};
use maplibre_native::file_source::{
    ErrorReason, FileSourceType, ResourceKind, ResourceRequest, Response as MlnResponse,
    TokioFileSource, register_tokio_file_source_with_handle,
};
use tokio::sync::{OnceCell, Semaphore};
use turnout_core::tile_cover::TileId;

use crate::server_core::{UnpoisonExt, CONNECT_TIMEOUT, USER_AGENT};

/// Upper bound on concurrent upstream fetches across all render workers. On a
/// cold pan into a new area the renderers request many tiles at once (several
/// vector sources per tile, plus glyphs/sprites); over HTTP/1.1 each in-flight
/// fetch needs its own pooled connection, so this bounds how many rounds a fresh
/// viewport takes. Matches the offline vector download, which streams 64
/// concurrent HTTP/1.1 fetches to the same host without trouble.
const MAX_CONCURRENT_FETCHES: usize = 64;
/// Bound speculative vector bodies to 4 MiB in total. Larger tiles go
/// through the ordinary on-demand path.
const LOOKAHEAD_TILES: usize = 6;
const LOOKAHEAD_REQUESTS: usize = 32;
const LOOKAHEAD_BYTES: usize = 128 * 1024;
const REQUEST_TIMEOUT_SECS: u64 = 30;
/// Fallback freshness when the upstream response carries no cache metadata, so
/// mbgl does not re-fetch unconditionally on every ambient-cache revalidation.
const DEFAULT_EXPIRES_SECS: u64 = 3600;
/// Backoff schedule for transient fetch failures (connection, 429, 5xx). One
/// entry per retry; coalesced waiters share the retries with the fetch.
const RETRY_BACKOFF_MS: &[u64] = &[200, 500, 1500];

/// Per-request ceiling on the HTTP/2 client. Normal ORM fetches are well under a
/// second, so a request that runs this long is treated as an HTTP/2 stall — the
/// failure mode that made HTTP/2 unusable for dense ORM tiles. Kept well below
/// the HTTP/1.1 client's `REQUEST_TIMEOUT_SECS` so a hang surfaces quickly.
const H2_STALL_TIMEOUT_SECS: u64 = 10;
/// Consecutive HTTP/2 stalls before the source downgrades to HTTP/1.1 for the
/// rest of the session (one-way — no flapping back to HTTP/2).
const H2_STALL_DOWNGRADE: u32 = 3;

/// How long maplibre-native's disk cache keeps a bundled glyph range before asking
/// again. Serving one is free, so a short window lets an app update's glyphs land.
const BUNDLED_GLYPH_EXPIRES: Duration = Duration::from_hours(24);
/// How long an empty stand-in for an unavailable glyph range is kept, so a range
/// that failed while offline is fetched again later.
const EMPTY_GLYPH_EXPIRES: Duration = Duration::from_hours(1);

struct OrmNetworkSource {
    /// Preferred client: negotiates HTTP/2 over ALPN where the host offers it
    /// (the Cloudflare-fronted default does), multiplexing a cold viewport's
    /// fetches over one connection. Used until [`downgraded`](Self::downgraded).
    h2_client: reqwest::Client,
    /// Forced HTTP/1.1 client, used once HTTP/2 has stalled too many times —
    /// HTTP/2 caused permanent render hangs on dense ORM tiles on some setups.
    h1_client: reqwest::Client,
    /// One-way latch: set when HTTP/2 stalls repeatedly, after which every fetch
    /// uses `h1_client` for the rest of the session.
    downgraded: AtomicBool,
    /// Consecutive HTTP/2 stalls; any fast success resets it to zero.
    consecutive_stalls: AtomicU32,
    limiter: Arc<Semaphore>,
    /// In-flight coalescing map: URL → shared response cell. Only requests
    /// without cache validators join a cell; conditional re-validations are
    /// answered individually so a `304 Not Modified` never reaches a caller
    /// that has no cached body.
    inflight: Mutex<HashMap<String, Arc<OnceCell<MlnResponse>>>>,
}

/// A cache miss for a vector source tells us which URL pattern the style
/// needs at this zoom. Fetch that source for the next few visible tiles
/// while mbgl is rendering. The next render still checks its disk cache
/// first. Dropping a remote handle cancels a download the view left behind.
#[derive(Default)]
pub(crate) struct Lookahead {
    current: Option<TileId>,
    next: Vec<TileId>,
    pending: HashMap<String, (TileId, RemoteHandle<MlnResponse>)>,
}

impl Lookahead {
    pub(crate) fn prepare(&mut self, current: TileId, next: impl Iterator<Item = TileId>) {
        self.current = Some(current);
        self.next.clear();
        self.next.extend(next.take(LOOKAHEAD_TILES));
        self.pending
            .retain(|_, (id, _)| *id == current || self.next.contains(id));
    }

    fn source_prefix<'a>(&self, request: &'a ResourceRequest) -> Option<&'a str> {
        let current = self.current?;
        let tile = request.tile.as_ref()?;
        // Only exact XYZ requests can predict the next URL. Leave overzoom,
        // revalidations and the other renderer's sources to the normal path.
        if request.prior_etag.is_some()
            || request.prior_modified.is_some()
            || request.prior_expires.is_some()
            || request.prior_data.is_some()
            || request.data_range.is_some()
            || tile.z != current.z as i8
            || tile.x != current.x as i32
            || tile.y != current.y as i32
        {
            return None;
        }
        let prefix = tile.url_template.strip_suffix("/{z}/{x}/{y}")?;
        if request.url != format!("{prefix}/{}/{}/{}", current.z, current.x, current.y) {
            return None;
        }
        Some(prefix)
    }

    fn enqueue(&mut self, source: &Arc<OrmNetworkSource>, request: &ResourceRequest, prefix: &str) {
        for &id in &self.next {
            if self.pending.len() >= LOOKAHEAD_REQUESTS {
                break;
            }
            let url = format!("{prefix}/{}/{}/{}", id.z, id.x, id.y);
            self.pending.entry(url).or_insert_with_key(|url| {
                let source = Arc::clone(source);
                let mut next = request.clone();
                next.url.clone_from(url);
                let (task, handle) = async move { source.fetch(&next, true).await }.remote_handle();
                tokio::spawn(task);
                (id, handle)
            });
        }
    }
}

struct Network {
    source: Arc<OrmNetworkSource>,
    downloads: Arc<Mutex<Lookahead>>,
}

impl TokioFileSource for Network {
    fn can_request(&self, request: &ResourceRequest) -> bool {
        claims(&request.url)
    }

    async fn request(&self, request: ResourceRequest) -> MlnResponse {
        // A URL with no scheme (a relative font-face path) matches no file source, and
        // maplibre-native would wait on it forever; failing it fails only the tile.
        if !is_http(&request.url) {
            return MlnResponse::error(ErrorReason::Other, format!("unsupported URL {}", request.url));
        }
        // maplibre-native follows a fresh cache hit with a revalidation carrying the
        // cached expiry, and leaves it to the network source to hold that request
        // until then, as its own online source does. Revalidating at once costs an
        // upstream round trip and a cache write per resource. mbgl aborts the wait
        // when it drops the resource.
        if let Some(delay) = revalidation_delay(request.prior_expires, SystemTime::now()) {
            tokio::time::sleep(delay).await;
        }
        if request.kind == ResourceKind::Glyphs {
            return self.source.glyphs(request).await;
        }
        let pending = {
            let mut downloads = self.downloads.lock().unpoison();
            downloads.source_prefix(&request).map(|prefix| {
                let handle = downloads.pending.remove(&request.url);
                (prefix, handle)
            })
        };
        let Some((prefix, handle)) = pending else {
            return self.source.coalesced(&request).await;
        };
        let response = match handle {
            Some((_, handle)) => {
                let response = handle.await;
                if response.error.is_some()
                    || response.not_modified
                    || response.expires.is_some_and(|at| at <= SystemTime::now())
                {
                    return self.source.coalesced(&request).await;
                }
                response
            }
            None => self.source.coalesced(&request).await,
        };
        // mbgl can start a request for a cached empty tile and cancel it
        // straight away. Wait for a real response before looking ahead.
        if response.error.is_none() {
            self.downloads
                .lock()
                .unpoison()
                .enqueue(&self.source, &request, prefix);
        }
        response
    }
}

/// Whether this source answers `url`: http(s), plus any URL with no scheme, which no
/// other file source would answer.
fn claims(url: &str) -> bool {
    is_http(url) || !url.contains("://")
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// How long a revalidation must wait for its cached copy to expire, or `None` when
/// there is no cached copy or it has already expired.
fn revalidation_delay(prior_expires: Option<SystemTime>, now: SystemTime) -> Option<Duration> {
    prior_expires?.duration_since(now).ok().filter(|delay| !delay.is_zero())
}

/// A bundled glyph range: the range itself, or for a revalidation (the cache holds
/// it, `prior_expires` is set) not-modified, since bundled ranges never change.
/// Sending the body again makes maplibre-native parse and store it again.
fn bundled_glyphs(bytes: &[u8], prior_expires: Option<SystemTime>) -> MlnResponse {
    let response = if prior_expires.is_some() {
        MlnResponse::not_modified()
    } else {
        MlnResponse::data(bytes.to_vec())
    };
    response.with_expires(SystemTime::now() + BUNDLED_GLYPH_EXPIRES)
}

impl OrmNetworkSource {
    /// Answers a glyph range request: from the bundled ranges, else from the network,
    /// else with an empty range. maplibre-native fails a whole tile on a glyph range
    /// it can't load, so this never returns an error.
    async fn glyphs(&self, request: ResourceRequest) -> MlnResponse {
        let Some((stack, range)) = crate::orm_glyphs::parse_glyph_url(&request.url) else {
            return self.coalesced(&request).await;
        };
        if let Some(bytes) = crate::orm_glyphs::bundled(&stack, &range) {
            return bundled_glyphs(bytes, request.prior_expires);
        }
        let response = self.coalesced(&request).await;
        if response.error.is_none() && (response.data.is_some() || response.not_modified) {
            return response;
        }
        MlnResponse::data(crate::orm_glyphs::empty(&stack, &range))
            .with_expires(SystemTime::now() + EMPTY_GLYPH_EXPIRES)
    }

    /// Fetches `request`, sharing one upstream fetch among identical in-flight
    /// requests; conditional re-validations are fetched on their own.
    async fn coalesced(&self, request: &ResourceRequest) -> MlnResponse {
        if request.prior_etag.is_some() || request.prior_modified.is_some() {
            return self.fetch(request, false).await;
        }
        let cell = {
            let mut inflight = self.inflight.lock().unpoison();
            Arc::clone(inflight.entry(request.url.clone()).or_default())
        };
        let response = cell
            .get_or_init(|| self.fetch(request, false))
            .await
            .clone();
        let mut inflight = self.inflight.lock().unpoison();
        if inflight.get(&request.url).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            inflight.remove(&request.url);
        }
        response
    }

    fn new() -> Result<Self, reqwest::Error> {
        let base = || {
            reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .connect_timeout(CONNECT_TIMEOUT)
                .pool_max_idle_per_host(MAX_CONCURRENT_FETCHES)
        };
        // Default builder negotiates HTTP/2 via ALPN (and transparently uses
        // HTTP/1.1 against a host that doesn't offer h2), so a cold viewport
        // multiplexes over one connection. The shorter timeout surfaces a stall.
        let h2_client = base().timeout(Duration::from_secs(H2_STALL_TIMEOUT_SECS)).build()?;
        let h1_client = base()
            .http1_only()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()?;
        Ok(Self {
            h2_client,
            h1_client,
            downgraded: AtomicBool::new(false),
            consecutive_stalls: AtomicU32::new(0),
            limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_FETCHES)),
            inflight: Mutex::new(HashMap::new()),
        })
    }

    /// Records an HTTP/2 fetch outcome; after [`H2_STALL_DOWNGRADE`] consecutive
    /// stalls it latches [`downgraded`](Self::downgraded), so the rest of the
    /// session runs on HTTP/1.1. Any fast success resets the streak.
    fn note_h2_health(&self, stalled: bool) {
        if !stalled {
            self.consecutive_stalls.store(0, Ordering::Relaxed);
            return;
        }
        let streak = self.consecutive_stalls.fetch_add(1, Ordering::Relaxed) + 1;
        if streak >= H2_STALL_DOWNGRADE && !self.downgraded.swap(true, Ordering::Relaxed) {
            tracing::warn!("ORM HTTP/2 stalled {streak}x; downgrading this session to HTTP/1.1");
        }
    }

    /// Fetches with retries on transient failures. mbgl's built-in
    /// `OnlineFileSource` (which this source replaces) retried failed requests
    /// with backoff; without that, a single connection blip or 429 on any of a
    /// tile's composite sources fails the whole tile render — in Tile mode
    /// mbgl aborts the render, and the client shows a blank tile.
    async fn fetch(&self, request: &ResourceRequest, ahead: bool) -> MlnResponse {
        let start = Instant::now();
        let response = if ahead {
            self.fetch_once(request, true).await
        } else {
            self.fetch_with_retries(request).await
        };
        crate::telemetry::count_fetch(start.elapsed(), is_failure(&response));
        crate::telemetry::record_fetch(resource_kind(request.kind), start.elapsed(), is_failure(&response));
        response
    }

    async fn fetch_with_retries(&self, request: &ResourceRequest) -> MlnResponse {
        let mut response = self.fetch_once(request, false).await;
        for delay_ms in RETRY_BACKOFF_MS {
            if !is_transient(&response) {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
            response = self.fetch_once(request, false).await;
        }
        response
    }

    async fn fetch_once(&self, request: &ResourceRequest, ahead: bool) -> MlnResponse {
        let Ok(permit) = Arc::clone(&self.limiter).acquire_owned().await else {
            return MlnResponse::error(ErrorReason::Other, "fetch limiter closed");
        };
        let on_h2 = !self.downgraded.load(Ordering::Relaxed);
        let client = if on_h2 { &self.h2_client } else { &self.h1_client };
        let mut builder = client.get(&request.url);
        if let Some(referer) = referer_for(&request.url) {
            builder = builder.header(reqwest::header::REFERER, referer);
        }
        if let Some(etag) = &request.prior_etag {
            builder = builder.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let result = builder.send().await;
        drop(permit);

        // While still on HTTP/2, watch for the stall failure mode (a transport
        // timeout or connection error — the h2 client's short timeout turns a hang
        // into one) and downgrade the source after enough consecutive stalls.
        if on_h2 {
            let stalled = result.as_ref().err().is_some_and(|e| e.is_timeout() || e.is_connect());
            self.note_h2_health(stalled);
        }

        let response = match result {
            Ok(response) => response,
            Err(e) => return MlnResponse::error(send_error_reason(&e), error_chain(&e)),
        };
        into_mln_response(request, response, ahead).await
    }
}

/// The `Referer` openrailwaymap.app's tile endpoints require. Their nginx guards
/// the vector-tile paths with a coarse hotlink check that returns `403 Forbidden`
/// to any request with no `Referer` header (its value is not validated — any
/// non-empty referer passes; sprites, fonts and the site root are exempt). We
/// derive it from the request's own origin so it matches whatever ORM host is
/// configured, self-hosted bases included. `None` for a URL without a host.
pub(crate) fn referer_for(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}/", url.scheme()),
        None => format!("{}://{host}/", url.scheme()),
    })
}

/// The reason for a request that got no response. A connection that fails, times
/// out or closes before the response is transient: an HTTP/2 connection reset fails
/// every request on it within milliseconds, and each one succeeds on a retry.
fn send_error_reason(error: &reqwest::Error) -> ErrorReason {
    if error.is_timeout() || error.is_connect() || error.is_request() {
        ErrorReason::Connection
    } else {
        ErrorReason::Other
    }
}

/// `error` and its sources, so a log names the transport cause and not only
/// reqwest's "error sending request".
fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(Some(error), |e| e.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// Whether a response represents a failure worth retrying: rate limiting,
/// server errors, and transport failures. Not-found and other client errors
/// are final.
/// Whether a fetch failed to deliver the resource. A 404 is a normal empty tile
/// on ORM's endpoints, so only transport, server and other errors count.
/// A resource kind's name in the fetch metric.
fn resource_kind(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Style => "style",
        ResourceKind::Source => "source",
        ResourceKind::Tile => "tile",
        ResourceKind::Glyphs => "glyphs",
        ResourceKind::SpriteImage | ResourceKind::SpriteJSON => "sprite",
        ResourceKind::Image => "image",
        _ => "other",
    }
}

fn is_failure(response: &MlnResponse) -> bool {
    response
        .error
        .as_ref()
        .is_some_and(|e| !matches!(e.reason, ErrorReason::NotFound | ErrorReason::Success))
}

fn is_transient(response: &MlnResponse) -> bool {
    response.error.as_ref().is_some_and(|e| {
        matches!(
            e.reason,
            ErrorReason::Connection | ErrorReason::RateLimit | ErrorReason::Server
        )
    })
}

/// Per-endpoint fetch-health telemetry. mbgl treats a 404 tile as an empty tile
/// (see [`into_mln_response`]), so an ORM tile endpoint that disappears upstream
/// degrades the overlay silently: tiles render blank and nothing errors. This
/// surfaces that case. The tile server returns 204 for an in-range-but-empty tile
/// and 404 only for an endpoint/zoom it does not serve, so a per-endpoint window
/// that is almost entirely 404s means the endpoint is gone, not that the area is
/// sparse. One Sentry issue fires per process when that threshold is crossed and
/// the endpoint has kept failing for [`HEALTH_MIN_OUTAGE`].
const HEALTH_WINDOW: u32 = 40;
const HEALTH_FAIL_RATE: f32 = 0.9;
/// How long an endpoint must keep failing before it is reported. The ORM server
/// recreates its containers nightly, and a user panning through those seconds
/// fills a whole window with failures although nothing is wrong.
const HEALTH_MIN_OUTAGE: Duration = Duration::from_mins(1);

/// One endpoint's current window, and since when its windows have been failing.
#[derive(Default, Clone, PartialEq, Debug)]
struct EndpointWindow {
    requests: u32,
    failures: u32,
    failing_since: Option<Instant>,
}

#[derive(Default)]
struct FetchHealth {
    windows: Mutex<HashMap<String, EndpointWindow>>,
    reported: AtomicBool,
}

impl FetchHealth {
    fn record(&self, endpoint: &str, failed: bool, sample_url: &str) {
        self.record_at(endpoint, failed, sample_url, Instant::now());
    }

    fn record_at(&self, endpoint: &str, failed: bool, sample_url: &str, now: Instant) {
        if self.reported.load(Ordering::Relaxed) {
            return;
        }
        let tripped = {
            let mut windows = self.windows.lock().unpoison();
            let entry = windows.entry(endpoint.to_owned()).or_default();
            entry.requests += 1;
            entry.failures += u32::from(failed);
            if entry.requests < HEALTH_WINDOW {
                return;
            }
            let (requests, failures) = (entry.requests, entry.failures);
            (entry.requests, entry.failures) = (0, 0);
            #[allow(clippy::cast_precision_loss)]
            let failing = failures as f32 / requests as f32 >= HEALTH_FAIL_RATE;
            if !failing {
                entry.failing_since = None;
                return;
            }
            let since = *entry.failing_since.get_or_insert(now);
            let outage = now.saturating_duration_since(since);
            (outage >= HEALTH_MIN_OUTAGE).then_some((requests, failures, outage))
        };
        if let Some((requests, failures, outage)) = tripped
            && !self.reported.swap(true, Ordering::SeqCst)
        {
            tracing::error!(
                "ORM tile endpoint '{endpoint}' failed {failures} of its last {requests} fetches and has been failing for {}s; the OpenRailwayMap overlay is rendering blank or incomplete. An upstream tile-endpoint change is the usual cause. Sample: {sample_url}",
                outage.as_secs()
            );
        }
    }
}

/// A file every `OpenRailwayMap` server serves: the sprite index the style loads.
const PROBE_PATH: &str = "/sprite/symbols.json";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Checks that `base` serves the `OpenRailwayMap` stack by fetching its sprite
/// index. The error says, for the settings window, why it doesn't.
pub(crate) async fn probe_base(base: &str) -> Result<(), String> {
    if looks_like_overpass(base) {
        return Err(
            "This is an Overpass API address. This field takes an OpenRailwayMap tile server; leave it blank to use the default.".into(),
        );
    }
    let url = format!("{base}{PROBE_PATH}");
    let client = crate::server_core::http_client(PROBE_TIMEOUT).map_err(|e| error_chain(&e))?;
    let mut request = client.get(&url);
    if let Some(referer) = referer_for(&url) {
        request = request.header(reqwest::header::REFERER, referer);
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("{base} could not be reached: {}", error_chain(&e)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "{url} answered {status}, so {base} doesn't look like an OpenRailwayMap server."
        ));
    }
    let body = response
        .bytes()
        .await
        .map_err(|e| format!("{base} could not be reached: {}", error_chain(&e)))?;
    serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&body)
        .map(drop)
        .map_err(|_| {
            format!(
                "{url} is not a sprite index, so {base} doesn't look like an OpenRailwayMap server."
            )
        })
}

/// Whether `url` points at an Overpass API endpoint, the usual wrong address in
/// the ORM base field (the Overpass settings sit right above it).
fn looks_like_overpass(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.contains("overpass") || url.contains("/interpreter")
}

static FETCH_HEALTH: OnceLock<FetchHealth> = OnceLock::new();

fn fetch_health() -> &'static FetchHealth {
    FETCH_HEALTH.get_or_init(FetchHealth::default)
}

/// The health-tracking key for a request: the URL (minus query) with the trailing
/// `/{z}/{x}/{y}` dropped for tile requests, so every tile of one source group
/// shares a key. Non-tile resources (sprites) key on their full path.
fn endpoint_key(request: &ResourceRequest) -> String {
    endpoint_key_of(&request.url, request.tile.is_some())
}

fn endpoint_key_of(url: &str, is_tile: bool) -> String {
    let url = url.split('?').next().unwrap_or(url);
    if is_tile {
        // Drop the trailing `/{z}/{x}/{y}` to leave the source path.
        let mut end = url.len();
        for _ in 0..3 {
            match url[..end].rfind('/') {
                Some(slash) => end = slash,
                None => return url.to_owned(),
            }
        }
        return url[..end].to_owned();
    }
    url.to_owned()
}

async fn tile_body(mut response: reqwest::Response, ahead: bool) -> Result<Vec<u8>, String> {
    if !ahead {
        return response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| e.to_string());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > LOOKAHEAD_BYTES - bytes.len() {
            return Err("tile too large for preview lookahead".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn into_mln_response(
    request: &ResourceRequest,
    response: reqwest::Response,
    ahead: bool,
) -> MlnResponse {
    let status = response.status();
    // A 429 is rate limiting, not an endpoint failure, so leave it out of the signal.
    if status.as_u16() != 429 {
        let failed = matches!(status.as_u16(), 404 | 500..=599);
        fetch_health().record(&endpoint_key(request), failed, &request.url);
    }
    match status.as_u16() {
        200..=203 | 205..=299 => {
            let (etag, expires, must_revalidate) = cache_metadata(response.headers());
            match tile_body(response, ahead).await {
                Ok(body) => {
                    let mut mln = MlnResponse::data(body)
                        .with_expires(expires)
                        .with_must_revalidate(must_revalidate);
                    if let Some(etag) = etag {
                        mln = mln.with_etag(etag);
                    }
                    mln
                }
                Err(e) => MlnResponse::error(ErrorReason::Connection, e),
            }
        }
        204 => MlnResponse::no_content(),
        304 => {
            let (etag, expires, must_revalidate) = cache_metadata(response.headers());
            // Mirrors mbgl's OnlineFileSource contract: `prior_data` present means
            // the requester is still waiting for a body (the cached copy was stale),
            // so the cached bytes are replayed as a plain data response; without it
            // the requester already has the body and a bare not-modified suffices.
            let mut mln = match request.prior_data.clone() {
                Some(data) => MlnResponse::data(data),
                None => MlnResponse::not_modified(),
            };
            mln = mln.with_expires(expires).with_must_revalidate(must_revalidate);
            mln.modified = request.prior_modified;
            match etag.or_else(|| request.prior_etag.clone()) {
                Some(etag) => mln.with_etag(etag),
                None => mln,
            }
        }
        // mbgl convention: a missing tile is an empty tile, not an error.
        404 if request.tile.is_some() => MlnResponse::no_content(),
        404 => MlnResponse::error(ErrorReason::NotFound, format!("404 for {}", request.url)),
        429 => {
            let mln = MlnResponse::error(ErrorReason::RateLimit, "HTTP 429");
            match retry_after(response.headers()) {
                Some(after) => mln.with_retry_after(SystemTime::now() + after),
                None => mln,
            }
        }
        500..=599 => MlnResponse::error(ErrorReason::Server, format!("HTTP {status}")),
        _ => MlnResponse::error(ErrorReason::Other, format!("HTTP {status}")),
    }
}

/// Extracts (`ETag`, `Expires`, must-revalidate) for mbgl's ambient cache. The
/// expiry comes from `Cache-Control: max-age`, falling back to a fixed window
/// so uncached upstream responses still get a sane revalidation interval.
fn cache_metadata(headers: &reqwest::header::HeaderMap) -> (Option<String>, SystemTime, bool) {
    let etag = headers
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let cache_control = headers
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let max_age = cache_control
        .split(',')
        .filter_map(|d| d.trim().strip_prefix("max-age="))
        .find_map(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_EXPIRES_SECS);
    let must_revalidate =
        cache_control.contains("must-revalidate") || cache_control.contains("no-cache");
    (etag, SystemTime::now() + Duration::from_secs(max_age), must_revalidate)
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Registers the shared source as the process-global mbgl `Network` file source.
/// Must run before any renderer is constructed; `handle`'s runtime must outlive
/// every renderer.
pub(crate) fn register(
    handle: tokio::runtime::Handle,
    downloads: Arc<Mutex<Lookahead>>,
) -> Result<(), reqwest::Error> {
    register_tokio_file_source_with_handle(
        FileSourceType::Network,
        handle,
        Network {
            source: Arc::new(OrmNetworkSource::new()?),
            downloads,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_lookahead_keeps_only_the_current_and_next_visible_tiles() {
        let mut downloads = Lookahead::default();
        let tile = |x| TileId { z: 14, x, y: 5409 };
        let view = (8580..8600).map(tile);
        downloads.prepare(tile(8579), view);
        assert_eq!(downloads.next.len(), LOOKAHEAD_TILES);
        let mut tasks = Vec::new();
        for &id in &downloads.next {
            let (task, handle) = std::future::pending().remote_handle();
            tasks.push(task);
            downloads.pending.insert(id.x.to_string(), (id, handle));
        }
        downloads.prepare(tile(8582), [tile(8583)].into_iter());
        assert_eq!(downloads.pending.len(), 2);
        assert!(downloads.pending.contains_key("8582"));
        assert!(downloads.pending.contains_key("8583"));
        // Remote handles for the tiles outside the view were dropped. Only
        // those tasks can complete without their network future resolving.
        for (index, task) in tasks.into_iter().enumerate() {
            assert_eq!(task.now_or_never().is_none(), matches!(index, 2 | 3));
        }
    }

    #[test]
    fn revalidation_waits_only_for_a_fresh_cached_copy() {
        let now = SystemTime::now();
        let minute = Duration::from_mins(1);
        assert_eq!(revalidation_delay(Some(now + minute), now), Some(minute));
        assert_eq!(revalidation_delay(Some(now - minute), now), None);
        assert_eq!(revalidation_delay(Some(now), now), None);
        assert_eq!(revalidation_delay(None, now), None);
    }

    #[test]
    fn bundled_glyphs_revalidate_as_not_modified() {
        let fresh = bundled_glyphs(b"pbf", None);
        assert_eq!(fresh.data.as_deref(), Some(&b"pbf"[..]));
        assert!(!fresh.not_modified);
        let revalidated = bundled_glyphs(b"pbf", Some(SystemTime::now()));
        assert!(revalidated.not_modified);
        assert!(revalidated.data.is_none());
        assert!(revalidated.expires.is_some_and(|expires| expires > SystemTime::now()));
    }

    #[test]
    fn claims_scheme_less_urls_but_not_other_sources() {
        assert!(claims("https://orm.sorlie.io/railway_signals/16/1/2"));
        assert!(claims("/font/NotoSans-Italic.ttf"));
        assert!(!is_http("/font/NotoSans-Italic.ttf"));
        for url in ["file:///glyphs/a.pbf", "mbtiles:///x.mbtiles", "pmtiles://x.pmtiles"] {
            assert!(!claims(url), "{url}");
        }
    }

    #[test]
    fn a_connection_closed_before_the_response_is_retried() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        std::thread::spawn(move || drop(listener.accept()));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let error = rt
            .block_on(reqwest::Client::new().get(format!("http://{addr}/railway_signals/16/1/2")).send())
            .expect_err("the server closes the connection");

        assert!(!error.is_connect() && !error.is_timeout(), "{error:?}");
        let response = MlnResponse::error(send_error_reason(&error), error_chain(&error));
        assert!(is_transient(&response), "{}", error_chain(&error));
        assert!(error_chain(&error).len() > error.to_string().len(), "the chain names the cause");
    }

    #[test]
    fn missing_tiles_are_not_failures() {
        assert!(!is_failure(&MlnResponse::error(ErrorReason::NotFound, "404")));
        assert!(is_failure(&MlnResponse::error(ErrorReason::Connection, "reset")));
        assert!(is_failure(&MlnResponse::error(ErrorReason::Server, "502")));
    }

    #[test]
    fn referer_matches_request_origin() {
        assert_eq!(
            referer_for("https://openrailwaymap.app/railway_line_high/8/136/85").as_deref(),
            Some("https://openrailwaymap.app/")
        );
        // A self-hosted base with an explicit port keeps the port in the referer.
        assert_eq!(
            referer_for("http://192.168.1.2:8080/standard/14/8580/5410").as_deref(),
            Some("http://192.168.1.2:8080/")
        );
        assert_eq!(referer_for("not a url"), None);
    }

    #[test]
    fn endpoint_key_strips_tile_coords() {
        assert_eq!(
            endpoint_key_of("https://openrailwaymap.app/railway_line_high,railway_text_km/12/2046/1362", true),
            "https://openrailwaymap.app/railway_line_high,railway_text_km"
        );
        // Non-tile resources (sprites) keep their full path.
        assert_eq!(
            endpoint_key_of("https://openrailwaymap.app/sprite/symbols.json", false),
            "https://openrailwaymap.app/sprite/symbols.json"
        );
        // A query string is dropped so cache-busting params don't fragment the key.
        assert_eq!(
            endpoint_key_of("https://openrailwaymap.app/standard_railway_switch_ref/17/x/y?v=2", true),
            "https://openrailwaymap.app/standard_railway_switch_ref"
        );
    }

    #[test]
    fn fetch_health_reports_a_dead_endpoint_once() {
        let health = FetchHealth::default();
        let ep = "https://openrailwaymap.app/standard_railway_text_stations";
        let start = Instant::now();
        // Failing windows a minute apart trip the report exactly once.
        for at in [start, start + HEALTH_MIN_OUTAGE] {
            for _ in 0..HEALTH_WINDOW {
                health.record_at(ep, true, "https://openrailwaymap.app/standard_railway_text_stations/12/2046/1362", at);
            }
        }
        assert!(health.reported.load(Ordering::Relaxed), "a predominantly-failing endpoint reports");
        // Later records are no-ops once reported.
        let before = health.windows.lock().unpoison().clone();
        health.record(ep, true, "x");
        assert_eq!(*health.windows.lock().unpoison(), before, "no more work after reporting");
    }

    #[test]
    fn overpass_addresses_are_recognized() {
        assert!(looks_like_overpass(
            "https://maps.mail.ru/osm/tools/overpass/api/interpreter"
        ));
        assert!(looks_like_overpass(
            "https://overpass.kumi.systems/api/interpreter"
        ));
        assert!(looks_like_overpass("https://example.org/api/interpreter"));
        assert!(!looks_like_overpass("https://orm.sorlie.io"));
        assert!(!looks_like_overpass("https://openrailwaymap.app"));
    }

    #[test]
    fn fetch_health_ignores_a_short_outage() {
        let health = FetchHealth::default();
        let ep = "https://orm.sorlie.io/railway_line_high,railway_text_km";
        let start = Instant::now();
        // A server restart: two failing windows within seconds, then it answers again.
        for (at, failed) in [(start, true), (start + Duration::from_secs(20), true), (start + Duration::from_secs(40), false)] {
            for _ in 0..HEALTH_WINDOW {
                health.record_at(ep, failed, "url", at);
            }
        }
        // Failing again later starts a new outage, not a continuation of the old one.
        for _ in 0..HEALTH_WINDOW {
            health.record_at(ep, true, "url", start + HEALTH_MIN_OUTAGE * 2);
        }
        assert!(!health.reported.load(Ordering::Relaxed), "a restart of seconds must not alarm");
    }

    #[test]
    fn fetch_health_tolerates_sparse_failures() {
        let health = FetchHealth::default();
        let ep = "https://openrailwaymap.app/openrailwaymap_boxes";
        // Mostly-successful fetches (the odd coverage-gap 404) never trip the report.
        for i in 0..(HEALTH_WINDOW * 3) {
            health.record(ep, i % 10 == 0, "url");
        }
        assert!(!health.reported.load(Ordering::Relaxed), "sparse 404s must not alarm");
    }

    #[test]
    fn h2_downgrades_after_consecutive_stalls_and_resets_on_success() {
        let src = OrmNetworkSource::new().expect("client build");
        assert!(!src.downgraded.load(Ordering::Relaxed));

        // Stalls interrupted by a fast success never reach the threshold.
        src.note_h2_health(true);
        src.note_h2_health(true);
        src.note_h2_health(false);
        assert!(!src.downgraded.load(Ordering::Relaxed), "success should reset the streak");

        // A run of consecutive stalls latches the one-way downgrade.
        for _ in 0..H2_STALL_DOWNGRADE {
            src.note_h2_health(true);
        }
        assert!(src.downgraded.load(Ordering::Relaxed));

        // A later success does not flap back to HTTP/2.
        src.note_h2_health(false);
        assert!(src.downgraded.load(Ordering::Relaxed), "downgrade is permanent for the session");
    }
}
