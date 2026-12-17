//! Performance data for Sentry: sampled traces of ORM tile requests and of app
//! start-up, and application metrics (render and fetch times, cache hits,
//! renderer count, memory).
//!
//! Traces and metrics carry the view, zoom and pixel ratio of a tile, never its
//! x/y, which would say where the user is looking.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use sentry::metrics;
use sentry::protocol::{SpanStatus, Unit, Value};

use crate::server_core::UnpoisonExt;

/// Share of cache-miss tile requests traced. A pan requests dozens of tiles, so
/// 1% still traces a few per session.
const TILE_TRACE_RATE: f32 = 0.01;
/// Share of app starts traced.
const START_TRACE_RATE: f32 = 1.0;
/// Transaction operations, which [`traces_sampler`] samples by.
const OP_TILE: &str = "orm.tile";
const OP_START: &str = "app.start";
/// How often counters and gauges are sent.
const REPORT_INTERVAL: Duration = Duration::from_mins(1);

/// Picks the sample rate for a transaction by its operation. Other operations
/// (none today) are not traced.
pub(crate) fn traces_sampler(ctx: &sentry::TransactionContext) -> f32 {
    match ctx.operation() {
        OP_TILE => TILE_TRACE_RATE,
        OP_START => START_TRACE_RATE,
        _ => 0.0,
    }
}

/// The GPU mbgl renders with, set once from the crash-reporting scope so every
/// render metric can be split by it.
static RENDER_DEVICE: OnceLock<String> = OnceLock::new();

pub(crate) fn set_render_device(name: &str) {
    let _ = RENDER_DEVICE.set(name.to_owned());
}

fn render_device() -> &'static str {
    RENDER_DEVICE.get().map_or("unknown", String::as_str)
}

/// When each stage of a tile's render ran, filled in by the render worker and the
/// PNG encoder and handed to every request waiting on the tile.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderTiming {
    pub render_start: SystemTime,
    pub render_end: SystemTime,
    pub encode_start: SystemTime,
    pub encode_end: SystemTime,
    /// An overzoomed tile cropped from a cached parent render.
    pub parent_reuse: bool,
    /// Upstream downloads that finished during the render, and whether one was
    /// slow or failed.
    pub fetches: u64,
    pub fetch_degraded: bool,
}

/// A tile request's view, zoom and pixel ratio, read from its style key.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileLabel<'a> {
    pub view: &'a str,
    pub zoom: u8,
    pub pixel_ratio: f32,
    /// `nimby` for NIMBY Rails, `preview` for the map inside Turnout.
    pub client: &'static str,
}

/// How a tile request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileOutcome {
    Ok,
    Evicted,
    Failed,
    Timeout,
}

impl TileOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Evicted => "evicted",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
        }
    }

    fn status(self) -> SpanStatus {
        match self {
            Self::Ok => SpanStatus::Ok,
            Self::Evicted => SpanStatus::Cancelled,
            Self::Failed => SpanStatus::InternalError,
            Self::Timeout => SpanStatus::DeadlineExceeded,
        }
    }
}

/// A cache-miss tile request, traced when sampled. Every request feeds the
/// `orm.tile.duration` metric.
pub(crate) struct TileTrace {
    /// Sent only when the sampler picks it.
    transaction: sentry::Transaction,
    started: Instant,
    started_at: SystemTime,
    view: String,
    zoom: u8,
    pixel_ratio: f32,
    client: &'static str,
}

impl TileTrace {
    pub(crate) fn start(label: TileLabel<'_>) -> Self {
        let ctx = sentry::TransactionContext::new(&format!("ORM tile {}", label.view), OP_TILE);
        let transaction = sentry::start_transaction(ctx);
        transaction.set_tag("view", label.view);
        transaction.set_tag("zoom", label.zoom);
        transaction.set_tag("pixel_ratio", label.pixel_ratio);
        transaction.set_tag("client", label.client);
        transaction.set_tag("render_device", render_device());
        Self {
            transaction,
            started: Instant::now(),
            started_at: SystemTime::now(),
            view: label.view.to_owned(),
            zoom: label.zoom,
            pixel_ratio: label.pixel_ratio,
            client: label.client,
        }
    }

    /// Records the request's outcome and, for a sampled request, sends its trace:
    /// the wait in the render queue, the render (with the downloads during it)
    /// and the PNG encode.
    pub(crate) fn finish(self, outcome: TileOutcome, timing: Option<&RenderTiming>) {
        metrics::distribution(
            "orm.tile.duration",
            self.started.elapsed().as_secs_f64() * 1000.0,
        )
        .unit(Unit::Millisecond)
        .attribute("view", self.view.clone())
        .attribute("zoom", i64::from(self.zoom))
        .attribute("pixel_ratio", f64::from(self.pixel_ratio))
        .attribute("client", self.client)
        .attribute("outcome", outcome.as_str())
        .attribute("render_device", render_device())
        .capture();
        let transaction = self.transaction;
        transaction.set_tag("outcome", outcome.as_str());
        if let Some(t) = timing {
            add_span(
                &transaction,
                "orm.queue",
                "wait for a render worker",
                self.started_at.min(t.render_start),
                t.render_start,
            );
            let render = add_span_open(
                &transaction,
                "orm.render",
                "render the tile",
                t.render_start,
            );
            render.set_data("parent_reuse", Value::Bool(t.parent_reuse));
            render.set_data("fetches", Value::from(t.fetches));
            render.set_data("fetch_degraded", Value::Bool(t.fetch_degraded));
            render.finish_with_timestamp(t.render_end);
            add_span(
                &transaction,
                "orm.encode",
                "encode the PNG",
                t.encode_start,
                t.encode_end,
            );
        }
        transaction.set_status(outcome.status());
        transaction.finish();
    }
}

fn add_span_open(
    transaction: &sentry::Transaction,
    op: &str,
    description: &str,
    start: SystemTime,
) -> sentry::Span {
    transaction.start_child_with_details(
        op,
        description,
        sentry::protocol::SpanId::default(),
        start,
    )
}

fn add_span(
    transaction: &sentry::Transaction,
    op: &str,
    description: &str,
    start: SystemTime,
    end: SystemTime,
) {
    add_span_open(transaction, op, description, start).finish_with_timestamp(end);
}

/// One finished render, request or prefetch.
pub(crate) struct RenderSample<'a> {
    pub label: TileLabel<'a>,
    pub elapsed: Duration,
    pub ok: bool,
    pub prefetch: bool,
    pub parent_reuse: bool,
}

pub(crate) fn record_render(sample: &RenderSample<'_>) {
    if sample.ok {
        RENDERS_OK.fetch_add(1, Ordering::Relaxed);
    } else {
        RENDERS_FAILED.fetch_add(1, Ordering::Relaxed);
    }
    metrics::distribution("orm.render.duration", sample.elapsed.as_secs_f64() * 1000.0)
        .unit(Unit::Millisecond)
        .attribute("view", sample.label.view.to_owned())
        .attribute("zoom", i64::from(sample.label.zoom))
        .attribute("pixel_ratio", f64::from(sample.label.pixel_ratio))
        .attribute("client", sample.label.client)
        .attribute("outcome", if sample.ok { "ok" } else { "error" })
        .attribute(
            "kind",
            if sample.prefetch {
                "prefetch"
            } else {
                "request"
            },
        )
        .attribute("parent_reuse", sample.parent_reuse)
        .attribute("render_device", render_device())
        .capture();
}

/// A render the watchdog gave up on.
pub(crate) fn record_hung_render(view: &str, zoom: u8) {
    metrics::counter("orm.render.hung", 1)
        .attribute("view", view.to_owned())
        .attribute("zoom", i64::from(zoom))
        .attribute("render_device", render_device())
        .capture();
}

/// A fetch (retries included) slower than this counts as slow in [`FetchStats`].
const SLOW_FETCH: Duration = Duration::from_secs(1);

/// Process-wide upstream fetch counts, so the render workers can tell slow tile
/// downloads from slow rendering (mbgl fetches a tile's sources inside its render).
static FETCHES: FetchCounters = FetchCounters {
    total: AtomicU64::new(0),
    slow: AtomicU64::new(0),
    failed: AtomicU64::new(0),
};

struct FetchCounters {
    total: AtomicU64,
    slow: AtomicU64,
    failed: AtomicU64,
}

/// A snapshot of the process-wide fetch counts (see [`fetch_stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FetchStats {
    pub total: u64,
    pub slow: u64,
    pub failed: u64,
}

impl FetchStats {
    /// Whether a fetch was slow or failed between `self` and the later `after`.
    pub fn degraded_since(self, after: Self) -> bool {
        after.slow > self.slow || after.failed > self.failed
    }
}

/// The upstream fetch counts so far this process.
pub(crate) fn fetch_stats() -> FetchStats {
    FetchStats {
        total: FETCHES.total.load(Ordering::Relaxed),
        slow: FETCHES.slow.load(Ordering::Relaxed),
        failed: FETCHES.failed.load(Ordering::Relaxed),
    }
}

/// Counts one upstream fetch (retries included) in [`fetch_stats`].
pub(crate) fn count_fetch(elapsed: Duration, failed: bool) {
    FETCHES.total.fetch_add(1, Ordering::Relaxed);
    if elapsed > SLOW_FETCH {
        FETCHES.slow.fetch_add(1, Ordering::Relaxed);
    }
    if failed {
        FETCHES.failed.fetch_add(1, Ordering::Relaxed);
    }
}

/// One upstream download, after its retries. `kind` is the resource type
/// (tile, glyphs, sprite).
pub(crate) fn record_fetch(kind: &'static str, elapsed: Duration, failed: bool) {
    metrics::distribution("orm.fetch.duration", elapsed.as_secs_f64() * 1000.0)
        .unit(Unit::Millisecond)
        .attribute("kind", kind)
        .attribute("outcome", if failed { "error" } else { "ok" })
        .capture();
}

static TILE_HITS: AtomicU64 = AtomicU64::new(0);
static TILE_MISSES: AtomicU64 = AtomicU64::new(0);
static RENDERS_OK: AtomicU64 = AtomicU64::new(0);
static RENDERS_FAILED: AtomicU64 = AtomicU64::new(0);
static LIVE_RENDERERS: AtomicUsize = AtomicUsize::new(0);
static FIRST_TILE: AtomicBool = AtomicBool::new(false);

/// A tile request served from the PNG cache.
pub(crate) fn count_cache_hit() {
    TILE_HITS.fetch_add(1, Ordering::Relaxed);
    note_first_tile();
}

/// A tile request that had to wait for a render.
pub(crate) fn count_cache_miss() {
    TILE_MISSES.fetch_add(1, Ordering::Relaxed);
}

/// The first tile served this run: how long after launch NIMBY Rails or the
/// preview got a picture.
pub(crate) fn note_first_tile() {
    if FIRST_TILE.swap(true, Ordering::Relaxed) {
        return;
    }
    metrics::distribution("app.first_tile", uptime().as_secs_f64() * 1000.0)
        .unit(Unit::Millisecond)
        .attribute("render_device", render_device())
        .capture();
}

/// Counts a live mbgl renderer. Every renderer holds GPU memory, so the count
/// over a session shows a leak.
pub(crate) fn renderer_built() {
    LIVE_RENDERERS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn renderer_dropped() {
    LIVE_RENDERERS.fetch_sub(1, Ordering::Relaxed);
}

/// Starts the thread that sends counters and gauges every [`REPORT_INTERVAL`].
/// Call only with a Sentry client bound.
pub fn spawn_reporter() {
    let spawned = std::thread::Builder::new()
        .name("telemetry".into())
        .spawn(|| {
            let mut memory = crate::process_memory::Sampler::new();
            let mut fetches = fetch_stats();
            loop {
                std::thread::sleep(REPORT_INTERVAL);
                report_counters();
                fetches = report_fetch_counts(fetches);
                report_gauges(&mut memory);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("telemetry reporter not started: {e}");
    }
}

fn send_count(name: &'static str, value: u64, attribute: Option<(&'static str, &'static str)>) {
    if value == 0 {
        return;
    }
    let metric = metrics::counter(name, value as f64);
    match attribute {
        Some((key, val)) => metric.attribute(key, val).capture(),
        None => metric.capture(),
    }
}

fn report_counters() {
    send_count(
        "orm.tile.requests",
        TILE_HITS.swap(0, Ordering::Relaxed),
        Some(("cache", "hit")),
    );
    send_count(
        "orm.tile.requests",
        TILE_MISSES.swap(0, Ordering::Relaxed),
        Some(("cache", "miss")),
    );
    send_count(
        "orm.renders",
        RENDERS_OK.swap(0, Ordering::Relaxed),
        Some(("outcome", "ok")),
    );
    send_count(
        "orm.renders",
        RENDERS_FAILED.swap(0, Ordering::Relaxed),
        Some(("outcome", "error")),
    );
}

fn report_fetch_counts(before: FetchStats) -> FetchStats {
    let now = fetch_stats();
    send_count("orm.fetches", now.total - before.total, None);
    send_count("orm.fetches.slow", now.slow - before.slow, None);
    send_count("orm.fetches.failed", now.failed - before.failed, None);
    now
}

fn report_gauges(memory: &mut crate::process_memory::Sampler) {
    let renderers = LIVE_RENDERERS.load(Ordering::Relaxed);
    metrics::gauge("orm.renderers", renderers as f64)
        .attribute("render_device", render_device())
        .capture();
    let sample = memory.sample();
    if let Some(bytes) = sample.resident {
        metrics::gauge("process.memory.resident", bytes as f64)
            .unit(Unit::Byte)
            .capture();
    }
    if let Some(bytes) = sample.footprint {
        metrics::gauge("process.memory.footprint", bytes as f64)
            .unit(Unit::Byte)
            .capture();
    }
    if let Some(bytes) = sample.gpu {
        metrics::gauge("gpu.memory.process", bytes as f64)
            .unit(Unit::Byte)
            .attribute("render_device", render_device())
            .capture();
    }
}

/// The app start-up trace, open from process start until the setup hook ends.
static APP_START: Mutex<Option<sentry::Transaction>> = Mutex::new(None);

/// Opens the start-up trace, backdated to process start. Call after `sentry::init`.
pub fn start_app_trace() {
    let ctx = sentry::TransactionContext::new("app start", OP_START);
    let started_at = SystemTime::now()
        .checked_sub(uptime())
        .unwrap_or_else(SystemTime::now);
    *APP_START.lock().unpoison() = Some(sentry::start_transaction_with_timestamp(ctx, started_at));
}

/// Runs `f` as a child span of the start-up trace, when one is open.
pub fn app_start_span<T>(op: &str, description: &str, f: impl FnOnce() -> T) -> T {
    let span = APP_START
        .lock()
        .unpoison()
        .as_ref()
        .map(|t| t.start_child(op, description));
    let result = f();
    if let Some(span) = span {
        span.finish();
    }
    result
}

/// Sends the start-up trace.
pub fn finish_app_trace() {
    if let Some(transaction) = APP_START.lock().unpoison().take() {
        transaction.set_tag("render_device", render_device());
        transaction.set_status(SpanStatus::Ok);
        transaction.finish();
    }
}

/// Process start, stamped by the first [`uptime`] call. Lets every event carry an
/// `uptime_s` tag, which separates startup crashes (init,
/// GPU, config) from steady-state ones (leaks, the tile pipeline).
static START: OnceLock<Instant> = OnceLock::new();

/// Time since process start. The first call stamps the start, so `main` calls it
/// first thing.
pub fn uptime() -> Duration {
    START.get_or_init(Instant::now).elapsed()
}

#[cfg(test)]
mod tests {
    use super::FetchStats;

    #[test]
    fn degraded_only_when_slow_or_failed_downloads_grew() {
        let before = FetchStats {
            total: 10,
            slow: 1,
            failed: 0,
        };
        assert!(!before.degraded_since(FetchStats {
            total: 25,
            slow: 1,
            failed: 0
        }));
        assert!(before.degraded_since(FetchStats {
            total: 11,
            slow: 2,
            failed: 0
        }));
        assert!(before.degraded_since(FetchStats {
            total: 11,
            slow: 1,
            failed: 1
        }));
    }
}
