//! The preview's base map: `OpenFreeMap`'s Positron and Dark vector styles,
//! rendered to 512 px PNG tiles by one maplibre-native renderer on its own
//! thread and served by the ORM server at `/basemap/{theme}/{z}/{y}/{x}.png`.
//! `OpenFreeMap` needs no key and allows app use; the app caches the tiles on
//! disk, so a view seen once is not rendered again. The renderer is built for
//! the first tile and dropped after [`RENDERER_IDLE`] without one.

use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maplibre_native::{ImageRenderer, ImageRendererBuilder, ResourceOptions, Tile};
use tokio::sync::oneshot;

use crate::server_core::UnpoisonExt;

/// The light (Positron) and dark style, loaded through the shared network
/// source and maplibre-native's disk cache.
const LIGHT_STYLE_URL: &str = "https://tiles.openfreemap.org/styles/positron";
const DARK_STYLE_URL: &str = "https://tiles.openfreemap.org/styles/dark";
/// Tile edge in pixels, rendered at pixel ratio 1 like the rail overlay's.
const TILE_SIZE: u32 = 512;
/// Deepest level rendered; the app scales the level-19 tile up beyond it.
const MAX_ZOOM: u8 = 19;
/// The renderer is dropped after this long without a tile. A rebuild loads the
/// style again, which mbgl answers from its disk cache.
const RENDERER_IDLE: Duration = Duration::from_secs(60);
/// Requests waiting for the renderer. The newest renders first; past the cap the
/// oldest is answered 204 so the map asks again if it still wants it.
const QUEUE_CAP: usize = 32;
/// How long a request waits for its tile before the server gives up.
const RENDER_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause after a failed renderer build, so an offline machine doesn't spin.
const BUILD_RETRY_DELAY: Duration = Duration::from_secs(2);
/// The styles change rarely; a week keeps the app's disk cache useful.
const CACHE_CONTROL: &str = "public, max-age=604800";
/// mbgl's disk cache of the styles' vector tiles, glyphs and sprites.
const MBGL_CACHE_BYTES: u64 = 128 * 1024 * 1024;
/// How long [`BaseMapTiles::stop`] waits for the worker to drop its renderer.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// The base map's colour scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    fn from_path(name: &str) -> Option<Self> {
        match name {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }

    fn style_url(self) -> &'static str {
        match self {
            Theme::Light => LIGHT_STYLE_URL,
            Theme::Dark => DARK_STYLE_URL,
        }
    }
}

/// How a request ended, for the HTTP answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Png(Bytes),
    /// Dropped from a full queue: the client may ask again.
    Evicted,
    Failed,
}

struct Job {
    theme: Theme,
    tile: (u8, u32, u32),
    reply: oneshot::Sender<Outcome>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    stopping: bool,
    running: bool,
}

/// The render thread's queue, shared with the HTTP handler.
pub(crate) struct BaseMapTiles {
    queue: Mutex<Queue>,
    wake: Condvar,
    stopped: Condvar,
    started: AtomicBool,
    cache_path: PathBuf,
}

impl BaseMapTiles {
    /// A queue whose renderer keeps its mbgl disk cache at `cache_path`. The
    /// thread starts with the first request.
    pub(crate) fn new(cache_path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            stopped: Condvar::new(),
            started: AtomicBool::new(false),
            cache_path,
        })
    }

    /// Queues a tile, newest first, answering the oldest waiting one
    /// [`Outcome::Evicted`] once the queue is full.
    fn push(self: &Arc<Self>, job: Job) {
        self.ensure_thread();
        let mut queue = self.queue.lock().unpoison();
        if queue.stopping {
            let _ = job.reply.send(Outcome::Failed);
            return;
        }
        queue.jobs.push_back(job);
        if queue.jobs.len() > QUEUE_CAP
            && let Some(stale) = queue.jobs.pop_front()
        {
            let _ = stale.reply.send(Outcome::Evicted);
        }
        drop(queue);
        self.wake.notify_one();
    }

    fn ensure_thread(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.queue.lock().unpoison().running = true;
        let tiles = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("basemap-render".into())
            .spawn(move || {
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tiles.run()));
                if outcome.is_err() {
                    tracing::warn!("the base map render thread panicked; base map tiles stop");
                }
                tiles.ended();
            });
        if let Err(e) = spawned {
            tracing::error!("could not start the base map render thread: {e}");
            self.ended();
        }
    }

    fn ended(&self) {
        let mut queue = self.queue.lock().unpoison();
        queue.running = false;
        for job in queue.jobs.drain(..) {
            let _ = job.reply.send(Outcome::Failed);
        }
        drop(queue);
        self.stopped.notify_all();
    }

    /// Stops the render thread and waits up to [`STOP_TIMEOUT`] for it to drop
    /// its renderer. A second call returns at once.
    pub(crate) fn stop(&self) {
        let mut queue = self.queue.lock().unpoison();
        queue.stopping = true;
        self.wake.notify_all();
        let (queue, wait) = self
            .stopped
            .wait_timeout_while(queue, STOP_TIMEOUT, |q| q.running)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if wait.timed_out() && queue.running {
            tracing::warn!("the base map renderer was still busy at shutdown");
        }
    }

    /// The next job, newest first. With a renderer alive it waits at most
    /// [`RENDERER_IDLE`] and returns `Idle` after. `Stop` once stopping.
    fn next(&self, holding_renderer: bool) -> Next {
        let mut queue = self.queue.lock().unpoison();
        loop {
            if queue.stopping {
                return Next::Stop;
            }
            if let Some(job) = queue.jobs.pop_back() {
                return Next::Job(job);
            }
            if !holding_renderer {
                queue = self.wake.wait(queue).unpoison();
                continue;
            }
            let (guard, wait) = self
                .wake
                .wait_timeout(queue, RENDERER_IDLE)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue = guard;
            if wait.timed_out() && queue.jobs.is_empty() && !queue.stopping {
                return Next::Idle;
            }
        }
    }

    fn run(&self) {
        let mut renderer: Option<Renderer> = None;
        loop {
            let job = match self.next(renderer.is_some()) {
                Next::Stop => return,
                Next::Idle => {
                    tracing::debug!("the base map renderer is idle, dropping it");
                    renderer = None;
                    continue;
                }
                Next::Job(job) => job,
            };
            if job.reply.is_closed() {
                continue;
            }
            let outcome = render(&mut renderer, &self.cache_path, job.theme, job.tile);
            if outcome == Outcome::Failed {
                renderer = None;
            }
            let _ = job.reply.send(outcome);
        }
    }
}

enum Next {
    Job(Job),
    Idle,
    Stop,
}

/// A renderer and the theme whose style it has loaded.
struct Renderer {
    renderer: ImageRenderer<Tile>,
    theme: Theme,
}

/// Renders one tile, building the renderer or switching its style first when
/// needed.
fn render(
    slot: &mut Option<Renderer>,
    cache_path: &Path,
    theme: Theme,
    (z, x, y): (u8, u32, u32),
) -> Outcome {
    if slot.as_ref().is_none_or(|r| r.theme != theme) {
        match load(slot.take(), cache_path, theme) {
            Ok(renderer) => *slot = Some(renderer),
            Err(e) => {
                tracing::warn!("the base map style didn't load: {e}");
                std::thread::sleep(BUILD_RETRY_DELAY);
                return Outcome::Failed;
            }
        }
    }
    let Some(renderer) = slot.as_mut() else {
        return Outcome::Failed;
    };
    match renderer.renderer.render_tile(z, x, y) {
        Ok(image) => crate::orm_tiles::encode_png(image.as_image())
            .map_or(Outcome::Failed, |png| Outcome::Png(Bytes::from(png))),
        Err(e) => {
            tracing::debug!("base map tile z{z} x{x} y{y} failed: {e}");
            Outcome::Failed
        }
    }
}

/// `previous` with `theme`'s style loaded, or a new renderer for it.
fn load(
    previous: Option<Renderer>,
    cache_path: &Path,
    theme: Theme,
) -> Result<Renderer, Box<dyn std::error::Error + Send + Sync>> {
    let mut renderer = match previous {
        Some(previous) => previous.renderer,
        None => build(cache_path)?,
    };
    let url = reqwest::Url::parse(theme.style_url())?;
    renderer.load_style_from_url(&url).wait()?;
    Ok(Renderer { renderer, theme })
}

fn build(
    cache_path: &Path,
) -> Result<ImageRenderer<Tile>, Box<dyn std::error::Error + Send + Sync>> {
    let size = NonZeroU32::new(TILE_SIZE).expect("nonzero tile size");
    let options = ResourceOptions::default()
        .with_cache_path(cache_path.to_path_buf())
        .with_maximum_cache_size(MBGL_CACHE_BYTES);
    ImageRendererBuilder::new()
        .with_size(size, size)
        .with_pixel_ratio(1.0_f32)
        .with_resource_options(options)
        .build_tile_renderer()
        .map_err(Into::into)
}

/// Answers `GET /basemap/{theme}/{z}/{y}/{x}.png`.
pub(crate) async fn serve(
    tiles: &Arc<BaseMapTiles>,
    theme: &str,
    z: u8,
    y: u32,
    x_png: &str,
) -> Response {
    let Some(theme) = Theme::from_path(theme) else {
        return text(StatusCode::NOT_FOUND, "no such base map");
    };
    let Some(x) = x_png
        .strip_suffix(".png")
        .and_then(|x| x.parse::<u32>().ok())
    else {
        return text(StatusCode::NOT_FOUND, "not a tile");
    };
    if z > MAX_ZOOM || x >= 1 << z || y >= 1 << z {
        return text(StatusCode::NOT_FOUND, "tile out of range");
    }
    let (reply, answer) = oneshot::channel();
    tiles.push(Job {
        theme,
        tile: (z, x, y),
        reply,
    });
    match tokio::time::timeout(RENDER_TIMEOUT, answer).await {
        Ok(Ok(Outcome::Png(png))) => (
            StatusCode::OK,
            [
                ("content-type", "image/png"),
                ("cache-control", CACHE_CONTROL),
            ],
            png,
        )
            .into_response(),
        Ok(Ok(Outcome::Evicted)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(Outcome::Failed) | Err(_)) => {
            text(StatusCode::SERVICE_UNAVAILABLE, "base map render failed")
        }
        Err(_) => text(StatusCode::GATEWAY_TIMEOUT, "base map render timed out"),
    }
}

fn text(status: StatusCode, body: &'static str) -> Response {
    (
        status,
        [("content-type", "text/plain")],
        Bytes::from_static(body.as_bytes()),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(x: u32) -> (Job, oneshot::Receiver<Outcome>) {
        let (reply, answer) = oneshot::channel();
        (
            Job {
                theme: Theme::Light,
                tile: (10, x, 0),
                reply,
            },
            answer,
        )
    }

    /// A queue whose thread never starts, so jobs stay where `push` put them.
    fn idle_queue() -> Arc<BaseMapTiles> {
        let tiles = BaseMapTiles::new(PathBuf::from("unused.db"));
        tiles.started.store(true, Ordering::SeqCst);
        tiles
    }

    #[test]
    fn the_newest_request_is_rendered_first() {
        let tiles = idle_queue();
        let (first, _a) = job(1);
        let (second, _b) = job(2);
        tiles.push(first);
        tiles.push(second);
        let Next::Job(next) = tiles.next(false) else {
            panic!("a job is queued");
        };
        assert_eq!(next.tile, (10, 2, 0));
    }

    #[test]
    fn a_full_queue_answers_its_oldest_request_evicted() {
        let tiles = idle_queue();
        let (oldest, mut oldest_answer) = job(0);
        tiles.push(oldest);
        let mut answers = Vec::new();
        for x in 1..=QUEUE_CAP as u32 {
            let (next, answer) = job(x);
            tiles.push(next);
            answers.push(answer);
        }
        assert_eq!(oldest_answer.try_recv(), Ok(Outcome::Evicted));
        assert_eq!(tiles.queue.lock().unpoison().jobs.len(), QUEUE_CAP);
        assert!(
            answers.iter_mut().all(|a| a.try_recv().is_err()),
            "the rest still wait"
        );
    }

    #[test]
    fn a_stop_ends_every_wait() {
        let tiles = idle_queue();
        tiles.queue.lock().unpoison().stopping = true;
        assert!(matches!(tiles.next(true), Next::Stop));
        assert!(matches!(tiles.next(false), Next::Stop));
    }

    #[test]
    fn tiles_outside_the_grid_are_not_found() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let tiles = idle_queue();
        let status = |theme: &str, z: u8, y: u32, x: &str| {
            rt.block_on(serve(&tiles, theme, z, y, x)).status()
        };
        assert_eq!(status("sepia", 3, 0, "0.png"), StatusCode::NOT_FOUND);
        assert_eq!(status("light", 20, 0, "0.png"), StatusCode::NOT_FOUND);
        assert_eq!(status("light", 3, 8, "0.png"), StatusCode::NOT_FOUND);
        assert_eq!(status("dark", 3, 0, "8.png"), StatusCode::NOT_FOUND);
        assert_eq!(status("dark", 3, 0, "x.png"), StatusCode::NOT_FOUND);
    }
}
