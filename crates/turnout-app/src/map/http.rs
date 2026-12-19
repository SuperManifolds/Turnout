//! Tiles over HTTP: Turnout's own servers on 127.0.0.1 (the same ports and
//! URLs NIMBY Rails uses) and the remote base map with its disk cache.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use futures::future::BoxFuture;
use reqwest::header::{CACHE_CONTROL, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH};
use reqwest::{Client, StatusCode};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::basemap::is_watermark;
use super::disk_cache::{DiskTileCache, Response, max_age};
use super::layer::Origin;
use super::source::{Fetched, MAX_TILE_BYTES, TileError, TileRequest, TileSource};

/// Marks the map's requests so Turnout's servers can tell them from NIMBY's.
pub const PREVIEW_HEADER: &str = "X-Turnout-Preview";
/// Turnout's identifying User-Agent for remote services.
pub const USER_AGENT: &str = concat!(
    "Turnout/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/SuperManifolds/Turnout)"
);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// ORM renders can queue behind NIMBY's tiles, so local requests wait longer.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(20);
const LOCAL_IDLE_PER_HOST: usize = 16;

/// Fetches tiles with reqwest on a tokio runtime the app owns.
pub struct HttpTileSource {
    runtime: Handle,
    local: Client,
    remote: Client,
    cache: Option<Arc<DiskTileCache>>,
}

impl HttpTileSource {
    /// A source spawning its requests on `runtime`, caching base map tiles in
    /// `cache` when given.
    pub fn new(runtime: Handle, cache: Option<Arc<DiskTileCache>>) -> Result<Self, reqwest::Error> {
        let mut preview = HeaderMap::new();
        preview.insert(PREVIEW_HEADER, HeaderValue::from_static("1"));
        // A system proxy must never see loopback traffic.
        let local = Client::builder()
            .no_proxy()
            .user_agent(USER_AGENT)
            .default_headers(preview)
            .pool_max_idle_per_host(LOCAL_IDLE_PER_HOST)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(LOCAL_TIMEOUT)
            .build()?;
        let remote = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REMOTE_TIMEOUT)
            .build()?;
        Ok(Self {
            runtime,
            local,
            remote,
            cache,
        })
    }
}

impl TileSource for HttpTileSource {
    fn fetch(&self, request: TileRequest) -> BoxFuture<'static, Result<Fetched, TileError>> {
        let handle = match request.origin {
            Origin::Loopback => self
                .runtime
                .spawn(fetch_local(self.local.clone(), request.url)),
            Origin::BaseMap => {
                // The rendered base map comes from Turnout's own server.
                let client = if is_loopback(&request.url) {
                    &self.local
                } else {
                    &self.remote
                };
                self.runtime
                    .spawn(fetch_base(client.clone(), self.cache.clone(), request.url))
            }
        };
        Box::pin(AbortOnDrop(handle))
    }
}

/// A tokio task that is aborted when its handle is dropped, so a tile that
/// leaves the view stops its request.
struct AbortOnDrop(JoinHandle<Result<Fetched, TileError>>);

impl Future for AbortOnDrop {
    type Output = Result<Fetched, TileError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0)
            .poll(cx)
            .map(|joined| joined.unwrap_or_else(|e| Err(TileError::Network(e.to_string()))))
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn fetch_local(client: Client, url: String) -> Result<Fetched, TileError> {
    let response = client.get(&url).send().await.map_err(|e| network(&e))?;
    match response.status() {
        StatusCode::OK => Ok(Fetched::Bytes(body(response).await?)),
        StatusCode::NO_CONTENT => Ok(Fetched::Evicted),
        StatusCode::NOT_FOUND => Ok(Fetched::Empty),
        status => Err(TileError::Status(status.as_u16())),
    }
}

async fn fetch_base(
    client: Client,
    cache: Option<Arc<DiskTileCache>>,
    url: String,
) -> Result<Fetched, TileError> {
    let cached = match &cache {
        Some(cache) => {
            blocking(cache, {
                let url = url.clone();
                move |c| c.get(&url, SystemTime::now()).ok().flatten()
            })
            .await
        }
        None => None,
    };
    let cached = match cached {
        Some(hit) if hit.fresh => return Ok(Fetched::Bytes(hit.body)),
        stale => stale,
    };
    let mut request = client.get(&url);
    if let Some(etag) = cached.as_ref().and_then(|c| c.etag.as_deref()) {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send().await.map_err(|e| network(&e))?;
    let status = response.status();
    let age = header(&response, CACHE_CONTROL.as_str()).and_then(|v| max_age(&v));
    if let (StatusCode::NOT_MODIFIED, Some(hit), Some(cache)) = (status, cached, &cache) {
        let url = url.clone();
        blocking(cache, move |c| c.refresh(&url, age, SystemTime::now()).ok()).await;
        return Ok(Fetched::Bytes(hit.body));
    }
    match status {
        StatusCode::OK => {}
        StatusCode::NO_CONTENT => return Ok(Fetched::Evicted),
        StatusCode::NOT_FOUND => return Ok(Fetched::Empty),
        other => return Err(TileError::Status(other.as_u16())),
    }
    let etag = header(&response, ETAG.as_str());
    let bytes = body(response).await?;
    if is_watermark(&bytes, etag.as_deref()) {
        return Err(TileError::Watermark);
    }
    if let Some(cache) = &cache {
        let (url, stored) = (url.clone(), bytes.clone());
        blocking(cache, move |c| {
            let response = Response {
                status: status.as_u16(),
                body: &stored,
                etag: etag.as_deref(),
                max_age: age,
            };
            c.put(&url, response, SystemTime::now()).ok()
        })
        .await;
    }
    Ok(Fetched::Bytes(bytes))
}

/// Whether `url` is on one of Turnout's own servers.
fn is_loopback(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
}

/// Runs a cache call on tokio's blocking pool. A panicked call counts as a miss.
async fn blocking<T: Send + 'static>(
    cache: &Arc<DiskTileCache>,
    call: impl FnOnce(&DiskTileCache) -> Option<T> + Send + 'static,
) -> Option<T> {
    let cache = Arc::clone(cache);
    tokio::task::spawn_blocking(move || call(&cache))
        .await
        .ok()
        .flatten()
}

fn header(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

async fn body(mut response: reqwest::Response) -> Result<Vec<u8>, TileError> {
    let too_large = || TileError::Decode("tile body exceeds size limit".into());
    let length = response.content_length().unwrap_or_default();
    if length > MAX_TILE_BYTES as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(length as usize);
    while let Some(chunk) = response.chunk().await.map_err(|e| network(&e))? {
        if chunk.len() > MAX_TILE_BYTES - bytes.len() {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn network(e: &reqwest::Error) -> TileError {
    TileError::Network(e.to_string())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use turnout_core::tile_cover::TileId;

    use super::*;
    use crate::map::disk_cache::BASEMAP_CACHE_BYTES;
    use crate::map::layer::LayerKey;

    const LIGHT: &[u8] = include_bytes!("../../tests/fixtures/carto-watermark-light.png");

    /// A request as the test server saw it.
    #[derive(Debug, Clone)]
    struct Seen {
        path: String,
        headers: Vec<(String, String)>,
    }

    impl Seen {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }

    struct Reply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    }

    type Route = dyn Fn(&Seen) -> Reply + Send + Sync;

    /// An HTTP/1.1 server on an ephemeral port that answers each request with
    /// `route` and closes the connection.
    fn serve(route: Box<Route>) -> (u16, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                reader.read_line(&mut line).expect("request line");
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let mut headers = Vec::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).expect("header");
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        headers.push((name.trim().to_owned(), value.trim().to_owned()));
                    }
                }
                let request = Seen { path, headers };
                let reply = route(&request);
                log.lock().expect("log").push(request);
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    let _ = write!(head, "{name}: {value}\r\n");
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&reply.body);
            }
        });
        (port, seen)
    }

    fn request(port: u16, path: &str, origin: Origin) -> TileRequest {
        TileRequest {
            layer: LayerKey::Orm,
            id: TileId { z: 1, x: 0, y: 0 },
            ratio: 1,
            url: format!("http://127.0.0.1:{port}{path}"),
            origin,
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime")
    }

    fn status_route(seen: &Seen) -> Reply {
        let status = seen.path.trim_start_matches('/').parse().unwrap_or(500);
        Reply {
            status,
            headers: Vec::new(),
            body: if status == 200 {
                b"png".to_vec()
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn loopback_statuses_map_to_tile_outcomes_and_carry_the_preview_header() {
        let rt = runtime();
        let (port, seen) = serve(Box::new(status_route));
        let source = HttpTileSource::new(rt.handle().clone(), None).expect("client");
        let fetch = |path: &str| rt.block_on(source.fetch(request(port, path, Origin::Loopback)));
        assert_eq!(fetch("/200"), Ok(Fetched::Bytes(b"png".to_vec())));
        assert_eq!(fetch("/204"), Ok(Fetched::Evicted));
        assert_eq!(fetch("/404"), Ok(Fetched::Empty));
        assert_eq!(fetch("/500"), Err(TileError::Status(500)));
        let seen = seen.lock().expect("log").clone();
        assert_eq!(seen.len(), 4);
        assert!(
            seen.iter().all(|s| s.header(PREVIEW_HEADER) == Some("1")),
            "{seen:?}"
        );
    }

    #[test]
    fn an_oversized_response_is_a_permanent_decode_error() {
        let rt = runtime();
        let (port, _) = serve(Box::new(|_| Reply {
            status: 200,
            headers: Vec::new(),
            body: vec![0; MAX_TILE_BYTES + 1],
        }));
        let source = HttpTileSource::new(rt.handle().clone(), None).expect("client");
        let answer = rt.block_on(source.fetch(request(port, "/5/16/10.png", Origin::Loopback)));
        assert!(matches!(answer, Err(TileError::Decode(_))));
    }

    #[test]
    fn a_watermark_from_the_base_map_is_an_error_and_never_cached() {
        let rt = runtime();
        let (port, _) = serve(Box::new(|_| Reply {
            status: 200,
            headers: vec![("Cache-Control", "public, max-age=2592000".into())],
            body: LIGHT.to_vec(),
        }));
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = Arc::new(
            DiskTileCache::open(&dir.path().join("basemap.db"), BASEMAP_CACHE_BYTES)
                .expect("cache"),
        );
        let source = HttpTileSource::new(rt.handle().clone(), Some(cache.clone())).expect("client");
        let answer = rt.block_on(source.fetch(request(port, "/5/16/10.png", Origin::BaseMap)));
        assert_eq!(answer, Err(TileError::Watermark));
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn base_tiles_come_from_the_cache_while_fresh_and_are_revalidated_when_stale() {
        let rt = runtime();
        let (port, seen) = serve(Box::new(|seen: &Seen| {
            if seen.header("If-None-Match") == Some("\"v1\"") {
                return Reply {
                    status: 304,
                    headers: vec![("Cache-Control", "max-age=60".into())],
                    body: Vec::new(),
                };
            }
            let age = if seen.path.contains("stale") {
                "0"
            } else {
                "60"
            };
            Reply {
                status: 200,
                headers: vec![
                    ("Cache-Control", format!("max-age={age}")),
                    ("ETag", "\"v1\"".into()),
                ],
                body: b"tile body".to_vec(),
            }
        }));
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = Arc::new(
            DiskTileCache::open(&dir.path().join("basemap.db"), BASEMAP_CACHE_BYTES)
                .expect("cache"),
        );
        let source = HttpTileSource::new(rt.handle().clone(), Some(cache)).expect("client");
        let fetch = |path: &str| rt.block_on(source.fetch(request(port, path, Origin::BaseMap)));
        let body = Ok(Fetched::Bytes(b"tile body".to_vec()));

        assert_eq!(fetch("/fresh.png"), body);
        assert_eq!(fetch("/fresh.png"), body);
        assert_eq!(
            seen.lock().expect("log").len(),
            1,
            "the second read is a cache hit"
        );

        assert_eq!(fetch("/stale.png"), body);
        assert_eq!(fetch("/stale.png"), body);
        let seen = seen.lock().expect("log").clone();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[2].header("If-None-Match"), Some("\"v1\""));
        assert!(
            seen.iter()
                .all(|s| s.header("User-Agent") == Some(USER_AGENT))
        );
    }

    #[test]
    fn the_rendered_base_map_is_fetched_from_the_local_server_and_a_204_asks_again() {
        let rt = runtime();
        let (port, seen) = serve(Box::new(status_route));
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = Arc::new(
            DiskTileCache::open(&dir.path().join("basemap.db"), BASEMAP_CACHE_BYTES)
                .expect("cache"),
        );
        let source = HttpTileSource::new(rt.handle().clone(), Some(cache)).expect("client");
        let fetch = |path: &str| rt.block_on(source.fetch(request(port, path, Origin::BaseMap)));
        assert_eq!(fetch("/204"), Ok(Fetched::Evicted));
        assert_eq!(fetch("/503"), Err(TileError::Status(503)));
        let seen = seen.lock().expect("log").clone();
        assert!(
            seen.iter().all(|s| s.header(PREVIEW_HEADER) == Some("1")),
            "loopback requests go through the local client: {seen:?}"
        );
    }
}
