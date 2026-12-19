//! Group servers against a local upstream: layer health from real fetches, the
//! byte-bounded caches, and the app's preview kept out of NIMBY activity.

use axum::response::Response;

use super::*;

/// Upstream tile columns: an image, a missing tile (404) and a refused one (403).
const IMAGE_X: u32 = 0;
const MISSING_X: u32 = 1;
const REFUSED_X: u32 = 2;
/// The upstream row whose every tile is a page that isn't an image (200).
const NOT_AN_IMAGE_Y: u32 = 1;
/// A typical encoded imagery tile, in bytes.
const ENCODED_TILE_BYTES: usize = 40 * 1024;
/// Zoom of every test tile; wide enough for the columns above.
const TEST_Z: u8 = 2;
const WMS_EXCEPTION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ServiceExceptionReport version="1.1.1">
  <ServiceException code="LayerNotDefined">Layer &quot;raudtee&quot; is not defined</ServiceException>
</ServiceExceptionReport>"#;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn png_tile() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(TILE_SIZE, TILE_SIZE, image::Rgba([200, 30, 30, 255]));
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode a PNG");
    png
}

async fn upstream_tile(Path((_z, x, y)): Path<(u8, u32, u32)>) -> Response {
    if y == NOT_AN_IMAGE_Y {
        return ([("content-type", "text/html")], "<html>maintenance</html>").into_response();
    }
    match x {
        IMAGE_X => ([("content-type", "image/png")], png_tile()).into_response(),
        REFUSED_X => StatusCode::FORBIDDEN.into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn wms_exception() -> Response {
    (
        [("content-type", "application/vnd.ogc.se_xml")],
        WMS_EXCEPTION,
    )
        .into_response()
}

/// Serves `app` on an ephemeral port: the port, and the sender that keeps it running.
async fn serve(app: Router) -> (u16, watch::Sender<bool>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    (port, server_core::spawn_with_shutdown(listener, app))
}

/// An upstream with XYZ tiles at `/{z}/{x}/{y}` and a WMS that only errors at `/wms`.
async fn upstream() -> (u16, watch::Sender<bool>) {
    serve(
        Router::new()
            .route("/{z}/{x}/{y}", get(upstream_tile))
            .route("/wms", get(wms_exception)),
    )
    .await
}

/// A group server on an ephemeral port.
async fn group_server() -> ServerHandle {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    let state = new_state(port, own_remote_cache());
    let shutdown_tx = server_core::spawn_with_shutdown(listener, router(Arc::clone(&state)));
    ServerHandle {
        port,
        state,
        shutdown_tx,
    }
}

/// GETs `path` from `group`, as the app's preview when `preview` is set.
async fn get_path(group: &ServerHandle, path: &str, preview: bool) {
    let mut request = reqwest::Client::new().get(format!("http://127.0.0.1:{}{path}", group.port));
    if preview {
        request = request.header(PREVIEW_HEADER, PREVIEW_HEADER_VALUE);
    }
    let response = request.send().await.expect("the group server answers");
    assert_eq!(response.status(), reqwest::StatusCode::OK, "{path}");
}

async fn get_tile(group: &ServerHandle, x: u32) {
    get_path(group, &format!("/{TEST_Z}/{x}/0"), false).await;
}

#[test]
fn a_missing_tile_is_a_problem_only_until_the_layer_draws_one() {
    runtime().block_on(async {
        let (upstream, _running) = upstream().await;
        let group = group_server().await;
        let url = format!("http://127.0.0.1:{upstream}/{{z}}/{{x}}/{{y}}");
        let id = group.add_xyz_layer_with_kind(url, "Topo".into(), LayerKind::Xyz);
        let problem = || group.layer_health(id).problem;

        get_tile(&group, MISSING_X).await;
        assert_eq!(
            problem(),
            Some(LayerProblem::NoTilesHere),
            "nothing drawn yet"
        );
        get_tile(&group, IMAGE_X).await;
        assert_eq!(problem(), None);
        get_tile(&group, MISSING_X).await;
        assert_eq!(problem(), None, "a 404 inside the layer's coverage");
        get_tile(&group, REFUSED_X).await;
        assert_eq!(problem(), Some(LayerProblem::Forbidden));
        get_tile(&group, IMAGE_X + 3).await;
        assert_eq!(
            problem(),
            Some(LayerProblem::Forbidden),
            "a 404 doesn't clear a refusal"
        );
    });
}

#[test]
fn a_wms_error_gives_the_servers_message() {
    runtime().block_on(async {
        let (upstream, _running) = upstream().await;
        let group = group_server().await;
        let id = group.add_wms_layer(
            format!("http://127.0.0.1:{upstream}/wms"),
            "raudtee".into(),
            crate::wms::DEFAULT_CRS.into(),
            "Raudtee".into(),
        );
        get_tile(&group, IMAGE_X).await;
        assert_eq!(
            group.layer_health(id).problem,
            Some(LayerProblem::ServerMessage(
                "Layer \"raudtee\" is not defined".into()
            ))
        );
    });
}

#[test]
fn tile_failures_log_once_per_layer_until_recovery() {
    const REQUESTS: usize = 24;
    let log = tempfile::NamedTempFile::new().expect("temporary log");
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(log.reopen().expect("log writer"))
        .finish();
    // Keep tracing's callsite interest independent of parallel tests without a subscriber.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    tracing::subscriber::with_default(subscriber, || {
        runtime().block_on(async {
            let (port, _running) = upstream().await;
            let group = group_server().await;
            let wms = group.add_wms_layer(
                format!("http://127.0.0.1:{port}/wms"),
                "raudtee".into(),
                crate::wms::DEFAULT_CRS.into(),
                "Raudtee".into(),
            );
            let apple = group.add_xyz_layer_with_kind(
                format!("http://127.0.0.1:{port}/{{z}}/{{x}}/{{y}}?source=apple-mapkit"),
                "Apple Maps".into(),
                LayerKind::Apple,
            );
            futures::future::join_all((0..REQUESTS).map(|_| get_tile(&group, REFUSED_X))).await;
            assert_eq!(
                group.layer_health(apple).problem,
                Some(LayerProblem::Forbidden)
            );
            get_tile(&group, IMAGE_X).await;
            assert_eq!(group.layer_health(apple).problem, None);
            get_tile(&group, REFUSED_X).await;
            assert_eq!(
                group.layer_health(apple).problem,
                Some(LayerProblem::Forbidden)
            );
            assert_eq!(
                group.layer_health(wms).problem,
                Some(LayerProblem::server_message(WMS_EXCEPTION))
            );
        });
    });
    let trace = std::fs::read_to_string(log.path()).expect("tile logs");
    assert_eq!(
        trace.matches("turnout_backend::tile_server").count(),
        4,
        "{trace}"
    );
    assert_eq!(trace.matches(LAYER_HEALTH_TARGET).count(), 4, "{trace}");
    assert_eq!(trace.matches("WMS layer=raudtee").count(), 1);
    assert_eq!(trace.matches("Apple: Forbidden").count(), 2);
    assert!(trace.contains(&format!("recovered after {REQUESTS} failures")));
    assert!(!trace.contains("source=apple-mapkit"));
}

#[test]
fn preview_requests_are_not_nimby_activity() {
    runtime().block_on(async {
        let group = group_server().await;
        let tile = format!("/{TEST_Z}/{IMAGE_X}/0");

        get_path(&group, "/tilejson.json", true).await;
        get_path(&group, &tile, true).await;
        assert_eq!(group.nimby_activity(), NimbyActivity::default());

        get_path(&group, "/tilejson.json", false).await;
        let activity = group.nimby_activity();
        assert!(activity.tilejson.is_some());
        assert_eq!(activity.tile, None, "NIMBY opened the link, no tiles yet");

        get_path(&group, &tile, false).await;
        assert!(group.nimby_activity().tile.is_some());
    });
}

#[test]
fn a_group_keeps_its_encoded_remote_tiles_within_the_byte_budget() {
    let group = detached(PREFERRED_PORT);
    let tiles = 2 * REMOTE_CACHE_BYTES / ENCODED_TILE_BYTES;
    for x in 0..u32::try_from(tiles).expect("tile count") {
        put_remote_cached(
            &group.state,
            group.generation(),
            1,
            12,
            x,
            0,
            Bytes::from(vec![0; ENCODED_TILE_BYTES]),
        );
    }
    let cache = group.state.remote_cache.lock().unpoison();
    assert_eq!(
        cache.bytes(),
        REMOTE_CACHE_BYTES / ENCODED_TILE_BYTES * ENCODED_TILE_BYTES
    );
    assert_eq!(cache.len(), REMOTE_CACHE_BYTES / ENCODED_TILE_BYTES);
}

#[test]
fn a_group_keeps_its_composited_tiles_within_the_byte_budget() {
    let group = detached(PREFERRED_PORT);
    let tiles = 2 * RENDER_CACHE_BYTES / ENCODED_TILE_BYTES;
    for x in 0..u32::try_from(tiles).expect("tile count") {
        group
            .state
            .render_cache
            .put((12, x, 0), Bytes::from(vec![0; ENCODED_TILE_BYTES]));
    }
    assert!(group.state.render_cache.bytes() <= RENDER_CACHE_BYTES);
    assert!(group.state.render_cache.contains(&(
        12,
        u32::try_from(tiles - 1).expect("tile count"),
        0
    )));
    assert!(
        !group.state.render_cache.contains(&(12, 0, 0)),
        "the oldest went"
    );
}

#[test]
fn a_tile_that_is_not_an_image_is_fetched_again() {
    runtime().block_on(async {
        let (upstream, _running) = upstream().await;
        let group = group_server().await;
        let url = format!("http://127.0.0.1:{upstream}/{{z}}/{{x}}/{{y}}");
        let id = group.add_xyz_layer_with_kind(url, "Topo".into(), LayerKind::Xyz);

        get_path(
            &group,
            &format!("/{TEST_Z}/{IMAGE_X}/{NOT_AN_IMAGE_Y}"),
            false,
        )
        .await;
        let not_an_image = (TEST_Z, IMAGE_X, NOT_AN_IMAGE_Y);
        assert!(get_remote_cached(&group.state, id, TEST_Z, IMAGE_X, NOT_AN_IMAGE_Y).is_none());
        assert!(!group.state.render_cache.contains(&not_an_image));

        get_tile(&group, IMAGE_X).await;
        assert!(get_remote_cached(&group.state, id, TEST_Z, IMAGE_X, 0).is_some());
        assert!(group.state.render_cache.contains(&(TEST_Z, IMAGE_X, 0)));
    });
}

#[test]
fn a_layer_leaving_a_group_takes_its_health_with_it() {
    let source = || SourceDef::Kmz {
        path: Some("/Users/ingrid/gone.kmz".into()),
    };
    let missing = LayerProblem::FileMissing("/Users/ingrid/gone.kmz".into());
    let group = detached(PREFERRED_PORT);

    let removed = group.add_unavailable_layer(source(), "Gone".into(), missing.clone());
    assert_eq!(group.layer_health(removed).problem, Some(missing.clone()));
    assert!(group.remove_layer(removed));
    assert_eq!(group.layer_health(removed), LayerHealth::default());

    let moved = group.add_unavailable_layer(source(), "Moved".into(), missing);
    assert!(group.take_layer(moved).is_some());
    assert_eq!(group.layer_health(moved), LayerHealth::default());
}

#[test]
fn a_source_edit_during_fetch_rejects_stale_cache_inserts() {
    runtime().block_on(async {
        let group = Arc::new(group_server().await);
        let edit = Arc::clone(&group);
        let (upstream, _running) = serve(Router::new().route(
            "/tile",
            get(move || async move {
                edit.update_apple_url(0, "https://tiles.example.org/{z}/{x}/{y}.png".into());
                png_tile()
            }),
        ))
        .await;
        let url = format!("http://127.0.0.1:{upstream}/tile");
        let id = group.add_xyz_layer_with_kind(url, "Imagery".into(), LayerKind::Apple);
        assert_eq!(id, 0);
        get_tile(&group, IMAGE_X).await;
        assert!(!group.state.render_cache.contains(&(TEST_Z, IMAGE_X, 0)));
        assert!(get_remote_cached(&group.state, id, TEST_Z, IMAGE_X, 0).is_none());
    });
}

#[test]
fn only_the_preview_retries_an_incomplete_composite() {
    runtime().block_on(async {
        let (upstream, _running) = upstream().await;
        let group = group_server().await;
        for x in [IMAGE_X, REFUSED_X] {
            let url = format!("http://127.0.0.1:{upstream}/{TEST_Z}/{x}/0");
            group.add_xyz_layer_with_kind(url, "Imagery".into(), LayerKind::Xyz);
        }
        let url = format!("http://127.0.0.1:{}/{TEST_Z}/0/0", group.port);
        let client = reqwest::Client::new();
        let nimby = client.get(&url).send().await.expect("NIMBY");
        assert_eq!(nimby.status(), StatusCode::OK);
        let bytes = nimby.bytes().await.expect("partial composite");
        assert_eq!(
            image::load_from_memory(&bytes)
                .expect("png")
                .to_rgba8()
                .get_pixel(0, 0)[3],
            255
        );
        let preview = client
            .get(url)
            .header(PREVIEW_HEADER, PREVIEW_HEADER_VALUE)
            .send()
            .await
            .expect("preview");
        assert_eq!(preview.status(), StatusCode::BAD_GATEWAY);
    });
}

#[test]
fn a_sign_in_page_is_not_a_successful_tile() {
    runtime().block_on(async {
        let (upstream, _running) = upstream().await;
        let group = group_server().await;
        let url = format!("http://127.0.0.1:{upstream}/{{z}}/{{x}}/{{y}}");
        let id = group.add_xyz_layer_with_kind(url, "Topo".into(), LayerKind::Xyz);
        get_path(&group, &format!("/{TEST_Z}/0/{NOT_AN_IMAGE_Y}"), false).await;
        assert!(matches!(
            group.layer_health(id).problem,
            Some(LayerProblem::ServerMessage(_))
        ));
        get_tile(&group, MISSING_X).await;
        assert_eq!(
            group.layer_health(id).problem,
            Some(LayerProblem::NoTilesHere)
        );
    });
}

#[test]
fn parallel_oversized_chunked_responses_are_rejected() {
    runtime().block_on(async {
        let (port, _running) = serve(Router::new().route(
            "/large",
            get(|| async {
                const CHUNK_SIZE: usize = 64 * 1024;
                let chunk = Bytes::from(vec![0; CHUNK_SIZE]);
                let chunks = (0..=fetch::MAX_TILE_BYTES / CHUNK_SIZE)
                    .map(move |_| Ok::<_, std::io::Error>(chunk.clone()));
                axum::body::Body::from_stream(futures::stream::iter(chunks))
            }),
        ))
        .await;
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/large");
        let requests = (0..=RENDER_SLOTS).map(|_| fetch_xyz_tile(&client, &url, 0, 0, 0));
        for result in futures::future::join_all(requests).await {
            assert!(matches!(result, Err(LayerProblem::ServerMessage(_))));
        }
    });
}

fn oslo_area(group: &ServerHandle) {
    let data = turnout_core::geojson_reader::parse_geojson(
        r#"{"type":"Polygon","coordinates":[
            [[10.74,59.905],[10.76,59.905],[10.76,59.915],[10.74,59.915],[10.74,59.905]],
            [[10.748,59.908],[10.75,59.908],[10.75,59.91],[10.748,59.91],[10.748,59.908]]
        ]}"#,
    )
    .expect("Oslo area");
    group
        .add_kmz_layer(data, None, LayerKind::GeoJson)
        .expect("area layer");
}

#[test]
fn polygon_interior_tiles_fill_and_keep_their_holes() {
    runtime().block_on(async {
        let group = group_server().await;
        oslo_area(&group);
        let url = format!("http://127.0.0.1:{}/16/34724/19064", group.port);
        let bytes = reqwest::get(url)
            .await
            .expect("tile")
            .bytes()
            .await
            .expect("PNG");
        let tile = image::load_from_memory(&bytes).expect("image").into_rgba8();
        assert!(tile.get_pixel(0, 0)[3] > 0);
        let (x, y) = turnout_core::geo::latlon_to_tile_pixel(59.909, 10.749, 16, 34724, 19064);
        assert_eq!(tile.get_pixel(x as u32, y as u32)[3], 0);
    });
}

#[test]
fn group_tilejson_covers_future_maps() {
    runtime().block_on(async {
        let group = group_server().await;
        oslo_area(&group);
        let url = format!("http://127.0.0.1:{}/tilejson.json", group.port);
        let json = reqwest::get(url)
            .await
            .expect("metadata")
            .text()
            .await
            .expect("JSON");
        let metadata: serde_json::Value = serde_json::from_str(&json).expect("TileJSON");
        assert_eq!(metadata["bounds"], serde_json::json!(WEB_MERCATOR_EXTENT));
    });
}

#[test]
fn no_content_outside_a_city_is_not_a_broken_layer() {
    runtime().block_on(async {
        let (port, _running) =
            serve(Router::new().route("/metro", get(async || StatusCode::NO_CONTENT))).await;
        let group = group_server().await;
        let id = group.add_xyz_layer_with_kind(
            format!("http://127.0.0.1:{port}/metro"),
            "Paris".into(),
            LayerKind::Xyz,
        );
        get_tile(&group, IMAGE_X).await;
        assert_eq!(group.layer_health(id).problem, None);
        get_path(&group, "/2/1/0", true).await;
    });
}

#[test]
fn unavailable_layer_does_not_retry_each_tile() {
    runtime().block_on(async {
        let requests = Arc::new(AtomicU32::new(0));
        let count = requests.clone();
        let (port, _running) = serve(Router::new().route(
            "/map",
            get(move || {
                count.fetch_add(1, Ordering::Relaxed);
                async { StatusCode::SERVICE_UNAVAILABLE }
            }),
        ))
        .await;
        let group = group_server().await;
        let id = group.add_xyz_layer_with_kind(
            format!("http://127.0.0.1:{port}/map"),
            "Survey".into(),
            LayerKind::Xyz,
        );
        get_tile(&group, IMAGE_X).await;
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        assert_eq!(group.layer_health(id).problem, Some(LayerProblem::Network));
        get_tile(&group, MISSING_X).await;
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn first_apple_tile_waits_for_refreshed_url() {
    runtime().block_on(async {
        let (port, _running) = upstream().await;
        let group = group_server().await;
        let (ready, pending) = watch::channel(false);
        group.state.apple_ready.set(pending).expect("install gate");
        let id = group.add_xyz_layer_with_kind(
            format!("http://127.0.0.1:{port}/2/2/0"),
            "Apple".into(),
            LayerKind::Apple,
        );
        let mut tile = std::pin::pin!(serve_tile(
            Path((2, 0, 0)),
            State(group.state.clone()),
            HeaderMap::new()
        ));
        assert!(futures::poll!(&mut tile).is_pending());
        group.update_apple_url(id, format!("http://127.0.0.1:{port}/2/0/0"));
        ready.send_replace(true);
        let response = tile.await.into_response();
        let bytes = axum::body::to_bytes(response.into_body(), fetch::MAX_TILE_BYTES)
            .await
            .expect("PNG");
        assert_eq!(
            image::load_from_memory(&bytes)
                .expect("image")
                .into_rgba8()
                .get_pixel(0, 0)[3],
            255
        );
    });
}
