//! Every URL NIMBY Rails saves, served by a backend started on the v0.8.0
//! settings fixture: the ORM overlay, each overlay group (relocated ids
//! included) and `CartoMetro`, plus a fixed port that is taken.
//!
//! The servers bind their real fixed ports, so the tests run one at a time
//! (`--test-threads=1`, and a lock for runs without it).
//! The ORM tile renders through the GPU and fetches from the ORM data server.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use turnout_backend::{Backend, BackendConfig, BackendEvent, BackendEvents, Server, ServerProblem};

const FIXTURE: &str = include_str!("fixtures/settings-v0.8.0.json");
const ORM_PORT: u16 = 17854;
const CARTOMETRO_PORT: u16 = 17972;
/// The fixture's groups and the ports they serve on: ids 1 and 119 move up by
/// 1000, off the ORM and `CartoMetro` ports.
const GROUP_PORTS: [(u32, u16); 5] = [(0, 17853), (1, 18854), (2, 17855), (119, 18972), (5, 17858)];
/// A `CartoMetro` city in the bundled catalog.
const CARTOMETRO_CITY: &str = "metro-tram-london";
/// A Bergen tile at zoom 12, inside the fixture's layers and the ORM data.
const ORM_TILE: (u8, u32, u32) = (12, 1180, 2108);
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// A first ORM tile builds a renderer and fetches its data.
const ORM_TILE_TIMEOUT: Duration = Duration::from_secs(180);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a previous test's servers may hold their ports while they stop.
const PORT_RELEASE_TIMEOUT: Duration = Duration::from_secs(10);
const PORT_RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// Held by each test for its whole run: every test binds the same fixed ports.
static FIXED_PORTS: Mutex<()> = Mutex::new(());

fn fixed_ports() -> MutexGuard<'static, ()> {
    FIXED_PORTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A temp data folder holding the fixture as `settings.json`.
fn seeded_settings() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("io.sorlie.turnout").join("settings.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("data folder");
    std::fs::write(&path, FIXTURE).expect("seed settings");
    (dir, path)
}

fn start(path: &std::path::Path) -> (Backend, BackendEvents) {
    Backend::start(&BackendConfig::new(path)).expect("backend starts")
}

/// Whether this machine can render ORM tiles at all (a GPU backend mbgl can
/// use). Without one the ORM server never starts and says why instead.
fn orm_can_render(backend: &Backend) -> bool {
    match backend.orm_health().disabled_reason {
        Some(reason) if backend.orm_port().is_none() && !reason.contains(&ORM_PORT.to_string()) => {
            eprintln!("ORM rendering is unavailable on this machine: {reason}");
            assert!(
                reason.contains("Vulkan") || reason.contains("GPU"),
                "an ORM server that didn't start says it's the GPU: {reason}"
            );
            false
        }
        _ => true,
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("HTTP client")
}

/// `GET url` on the backend's runtime: the status and body.
fn get(backend: &Backend, url: &str, timeout: Duration) -> (u16, Vec<u8>) {
    let client = client();
    backend.handle().block_on(async {
        let response = client
            .get(url)
            .timeout(timeout)
            .send()
            .await
            .unwrap_or_else(|e| panic!("GET {url}: {e}"));
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .await
            .unwrap_or_else(|e| panic!("body of {url}: {e}"));
        (status, body.to_vec())
    })
}

fn get_json(backend: &Backend, url: &str) -> Value {
    let (status, body) = get(backend, url, REQUEST_TIMEOUT);
    assert_eq!(status, 200, "GET {url}");
    serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{url} is not JSON: {e}"))
}

fn tile_template(tilejson: &Value) -> &str {
    tilejson["tiles"][0].as_str().expect("a tile template")
}

fn assert_png(backend: &Backend, url: &str, timeout: Duration) {
    let (status, body) = get(backend, url, timeout);
    assert_eq!(status, 200, "GET {url}");
    assert!(body.starts_with(PNG_SIGNATURE), "{url} is not a PNG");
}

/// Binds `port` on loopback as another program would, waiting for a previous
/// test's server to let go of it.
fn hold(port: u16) -> TcpListener {
    let deadline = Instant::now() + PORT_RELEASE_TIMEOUT;
    loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => return listener,
            Err(e) if Instant::now() >= deadline => panic!("port {port} stays busy: {e}"),
            Err(_) => std::thread::sleep(PORT_RETRY_INTERVAL),
        }
    }
}

fn drain(events: &mut BackendEvents) -> Vec<BackendEvent> {
    std::iter::from_fn(|| events.try_recv()).collect()
}

fn problem_for(problems: &[ServerProblem], server: Server) -> &ServerProblem {
    problems
        .iter()
        .find(|p| p.server == server)
        .unwrap_or_else(|| panic!("no problem reported for {server:?}: {problems:?}"))
}

#[test]
fn a_held_port_fails_loudly_and_never_moves() {
    let _ports = fixed_ports();
    let (_dir, path) = seeded_settings();
    let held = [
        hold(ORM_PORT),
        hold(CARTOMETRO_PORT),
        hold(GROUP_PORTS[0].1),
    ];
    let log = tempfile::NamedTempFile::new().expect("temporary log");
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::ERROR)
        .with_writer(log.reopen().expect("log writer"))
        .finish();
    let (backend, mut events) = tracing::subscriber::with_default(subscriber, || start(&path));
    let errors = std::fs::read_to_string(log.path()).expect("startup errors");
    let problems = backend.server_problems();
    for problem in &problems {
        let port = problem.port.to_string();
        assert_eq!(
            errors.lines().filter(|line| line.contains(&port)).count(),
            1,
            "Sentry receives one error for port {port}: {errors}"
        );
    }
    for (server, port) in [
        (Server::CartoMetro, CARTOMETRO_PORT),
        (Server::Group(0), GROUP_PORTS[0].1),
    ] {
        let problem = problem_for(&problems, server);
        assert_eq!(problem.port, port);
        assert!(problem.reason.contains(&port.to_string()), "{problem:?}");
    }
    if orm_can_render(&backend) {
        assert_eq!(problem_for(&problems, Server::Orm).port, ORM_PORT);
        assert!(
            backend.orm_port().is_none(),
            "the ORM server never moves to another port"
        );
        let reason = backend.orm_health().disabled_reason.expect("ORM says why");
        assert!(reason.contains(&ORM_PORT.to_string()), "{reason}");
    }
    let reported: Vec<ServerProblem> = drain(&mut events)
        .into_iter()
        .filter_map(|event| match event {
            BackendEvent::ServerUnavailable(problem) => Some(problem),
            _ => None,
        })
        .collect();
    assert_eq!(reported, problems, "each problem reaches the UI");

    let status = backend.overlay_status();
    let served: Vec<u32> = status.groups.iter().map(|g| g.id).collect();
    assert_eq!(
        served,
        [1, 2, 119, 5],
        "group 0 isn't served on another port"
    );
    let stored: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("settings")).expect("JSON");
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture");
    assert_eq!(
        stored["overlay_groups"], fixture["overlay_groups"],
        "every group stays saved"
    );
    drop(backend);
    drop(held);
}

#[test]
fn every_saved_url_is_served() {
    let _ports = fixed_ports();
    let (_dir, path) = seeded_settings();
    let (backend, _events) = start(&path);
    assert_eq!(backend.server_problems(), [], "every fixed port is free");

    check_groups(&backend);
    check_cartometro(&backend);
    if orm_can_render(&backend) {
        check_orm(&backend);
    }
}

fn check_groups(backend: &Backend) {
    let status = backend.overlay_status();
    let served: Vec<(u32, String)> = status
        .groups
        .iter()
        .map(|g| (g.id, g.tilejson_url.clone()))
        .collect();
    let expected: Vec<(u32, String)> = GROUP_PORTS
        .iter()
        .map(|(id, port)| (*id, format!("http://127.0.0.1:{port}/tilejson.json")))
        .collect();
    assert_eq!(served, expected);
    for (id, port) in GROUP_PORTS {
        let tilejson = get_json(backend, &format!("http://127.0.0.1:{port}/tilejson.json"));
        let template = tile_template(&tilejson);
        assert_eq!(
            template,
            format!("http://127.0.0.1:{port}/{{z}}/{{x}}/{{y}}"),
            "group {id}"
        );
        assert_eq!(
            tilejson["bounds"].as_array().map(Vec::len),
            Some(4),
            "group {id}"
        );
        // A coordinate outside zoom 0 reaches the tile route without fetching
        // the group's remote sources.
        let (status, _) = get(backend, &fill(template, 0, 1, 0), REQUEST_TIMEOUT);
        assert_eq!(status, 400, "group {id} answers its tile route");
    }
    // Group 0's layers are all local files (missing here), so it draws a tile
    // without the network.
    let (z, y, x) = ORM_TILE;
    let template = format!("http://127.0.0.1:{}/{{z}}/{{x}}/{{y}}", GROUP_PORTS[0].1);
    assert_png(backend, &fill(&template, z, x, y), REQUEST_TIMEOUT);
}

fn fill(template: &str, z: u8, x: u32, y: u32) -> String {
    template
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string())
}

fn check_cartometro(backend: &Backend) {
    let info = backend
        .handle()
        .block_on(backend.start_cartometro())
        .expect("CartoMetro runs");
    assert_eq!(info.base_url, format!("http://127.0.0.1:{CARTOMETRO_PORT}"));
    let city = info
        .cities
        .iter()
        .find(|c| c.slug == CARTOMETRO_CITY)
        .expect("the city is in the catalog");
    let tilejson = get_json(backend, &city.tilejson_url);
    assert_eq!(
        tile_template(&tilejson),
        format!("http://127.0.0.1:{CARTOMETRO_PORT}/{CARTOMETRO_CITY}/{{z}}/{{x}}/{{y}}.png")
    );
    assert_eq!(city.tile_url, tile_template(&tilejson));
    // A tile far outside the city has no coverage: 204, without the network.
    let (status, _) = get(backend, &fill(&city.tile_url, 10, 0, 0), REQUEST_TIMEOUT);
    assert_eq!(status, 204);
    let (status, _) = get(
        backend,
        &format!("http://127.0.0.1:{CARTOMETRO_PORT}/no-such-city/tilejson.json"),
        REQUEST_TIMEOUT,
    );
    assert_eq!(status, 404);
}

fn check_orm(backend: &Backend) {
    assert_eq!(backend.orm_port(), Some(ORM_PORT));
    let base = format!("http://127.0.0.1:{ORM_PORT}");

    // The first NIMBY Rails URL shape, from before views had names.
    let tilejson = get_json(backend, &format!("{base}/tilejson.json"));
    assert_eq!(
        tile_template(&tilejson),
        format!("{base}/orm/{{z}}/{{y}}/{{x}}.png")
    );
    // A legacy per-mode view keeps its own path.
    let tilejson = get_json(backend, &format!("{base}/speed/tilejson.json"));
    assert_eq!(
        tile_template(&tilejson),
        format!("{base}/speed/{{z}}/{{y}}/{{x}}.png")
    );
    // A URL with no query follows the app's live options.
    let tilejson = get_json(backend, &format!("{base}/orm/tilejson.json"));
    assert_eq!(
        tile_template(&tilejson),
        format!("{base}/orm/{{z}}/{{y}}/{{x}}.png")
    );
    // A copied URL carries its options, canonical, into the tile template.
    let copied = backend.orm_tilejson_url().expect("a copy URL");
    let query = backend.orm_query().expect("a query");
    assert!(
        query.contains("tracks=speed"),
        "the fixture's options: {query}"
    );
    assert_eq!(copied, format!("{base}/orm/tilejson.json?{query}"));
    let tilejson = get_json(backend, &copied);
    assert_eq!(
        tile_template(&tilejson),
        format!("{base}/orm/{{z}}/{{y}}/{{x}}.png?{query}")
    );

    // A tile as NIMBY Rails asks for it: y before x, no `@2x` suffix.
    let (z, y, x) = ORM_TILE;
    assert_png(
        backend,
        &format!("{base}/orm/{z}/{y}/{x}.png"),
        ORM_TILE_TIMEOUT,
    );
}
