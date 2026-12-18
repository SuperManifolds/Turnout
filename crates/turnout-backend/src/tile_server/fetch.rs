//! Fetching remote raster tiles (WMS / XYZ / `ArcGIS`) and reading local `MBTiles`,
//! plus the decode/cache helpers that turn fetched bytes into pixmaps.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use reqwest::StatusCode;
use tiny_skia::Pixmap;
use turnout_core::geo::{latlon_to_mercator, tile_bounds};

use crate::reproject::{TileProjection, is_web_mercator};
use crate::server_core::{self, UnpoisonExt};

use super::cache::layer_key;
use super::health::LayerProblem;
use super::{TileState, TILE_SIZE};

/// Room for an uncompressed 512 px WMS image plus PNG overhead.
pub(super) const MAX_TILE_BYTES: usize = 2 * 1024 * 1024;
/// A high-DPI upstream can send a larger tile than requested.
const MAX_TILE_EDGE: u32 = 1024;
const MAX_DECODE_BYTES: u64 = 8 * 1024 * 1024;

/// How a remote layer's tile is fetched over HTTP, resolved once per request.
pub(super) enum RemoteReq {
    /// Base URL, layer name and the projection the layer is requested in.
    Wms(String, String, String),
    ArcGis(String, String),
    Xyz(String),
}

fn decode_image(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_TILE_EDGE);
    limits.max_image_height = Some(MAX_TILE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    reader.decode()
}

/// An encoded tile's pixels as a tile-sized pixmap, resized when the server
/// sent another size; `None` when the bytes aren't an image.
pub(super) fn decode_remote_bytes(bytes: &[u8]) -> Option<Pixmap> {
    let dyn_img = decode_image(bytes).ok()?;
    let resized = if dyn_img.width() != TILE_SIZE || dyn_img.height() != TILE_SIZE {
        dyn_img.resize_exact(TILE_SIZE, TILE_SIZE, image::imageops::FilterType::Triangle)
    } else {
        dyn_img
    };
    let rgba = resized.into_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    Pixmap::from_vec(rgba.into_raw(), tiny_skia::IntSize::from_wh(w, h)?)
}

/// Returns a shared, cached read-only connection for `path`, opening it on first use.
pub(super) fn mbtiles_conn(state: &TileState, path: &str) -> Option<Arc<Mutex<rusqlite::Connection>>> {
    let mut conns = state.mbtiles_conns.lock().unpoison();
    if let Some(conn) = conns.get(path) {
        return Some(Arc::clone(conn));
    }
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ).ok()?;
    let arc = Arc::new(Mutex::new(conn));
    // Bounded LRU: evicting only drops this map's ref; an in-flight request keeps
    // its own Arc, so the connection closes when the last user releases it.
    conns.put(path.to_string(), Arc::clone(&arc));
    Some(arc)
}

pub(super) fn read_mbtiles_tile(conn: &rusqlite::Connection, z: u8, x: u32, tms_y: u32, max_zoom: u8) -> Option<Pixmap> {
    if z <= max_zoom {
        return query_mbtiles_tile(conn, z, x, tms_y);
    }
    overzoom_mbtiles_tile(conn, z, x, tms_y, max_zoom)
}

fn query_mbtiles_tile(conn: &rusqlite::Connection, z: u8, x: u32, tms_y: u32) -> Option<Pixmap> {
    let data: Vec<u8> = conn.query_row(
        "SELECT tile_data FROM tiles WHERE zoom_level = ?1 AND tile_column = ?2 AND tile_row = ?3",
        rusqlite::params![z, x, tms_y],
        |row| row.get(0),
    ).ok()?;
    decode_remote_bytes(&data)
}

fn overzoom_mbtiles_tile(conn: &rusqlite::Connection, z: u8, x: u32, tms_y: u32, max_zoom: u8) -> Option<Pixmap> {
    let dz = z - max_zoom;
    let y = turnout_core::geo::tms_y(z, tms_y);
    let parent_x = x >> dz;
    let parent_y = y >> dz;
    let parent_tms_y = (1u32 << max_zoom) - 1 - parent_y;
    let parent_pm = query_mbtiles_tile(conn, max_zoom, parent_x, parent_tms_y)?;

    let scale = 1u32 << dz;
    let sub_x = x - (parent_x * scale);
    let sub_y = y - (parent_y * scale);
    let region_size = TILE_SIZE / scale;
    let src_x = sub_x * region_size;
    let src_y = sub_y * region_size;

    let parent_img = image::RgbaImage::from_raw(TILE_SIZE, TILE_SIZE, parent_pm.take())?;
    let cropped = image::imageops::crop_imm(&parent_img, src_x, src_y, region_size, region_size);
    let upscaled = image::imageops::resize(&*cropped, TILE_SIZE, TILE_SIZE, image::imageops::FilterType::Triangle);
    let (w, h) = (upscaled.width(), upscaled.height());
    Pixmap::from_vec(upscaled.into_raw(), tiny_skia::IntSize::from_wh(w, h)?)
}

pub(super) fn get_remote_cached(state: &TileState, layer_id: u32, z: u8, x: u32, y: u32) -> Option<Bytes> {
    let mut cache = state.remote_cache.lock().unpoison();
    cache.get(&(layer_key(state.server_key, layer_id), z, x, y)).cloned()
}

pub(super) fn put_remote_cached(
    state: &TileState,
    generation: u64,
    layer_id: u32,
    z: u8,
    x: u32,
    y: u32,
    encoded: Bytes,
) {
    let mut cache = state.remote_cache.lock().unpoison();
    if state.generation.load(Ordering::Acquire) == generation {
        cache.put((layer_key(state.server_key, layer_id), z, x, y), encoded);
    }
}

/// A WMS layer's tile. Web Mercator layers are requested as the tile itself; any
/// other projection is requested as the box covering the tile and warped onto it.
pub(super) async fn fetch_wms_tile(
    client: &reqwest::Client,
    base_url: &str,
    layer_name: &str,
    crs: &str,
    z: u32, x: u32, y: u32,
) -> Result<Vec<u8>, LayerProblem> {
    if is_web_mercator(crs) {
        let (tile_w, tile_s, tile_e, tile_n) = tile_bounds(z, x, y);
        let (minx, miny) = latlon_to_mercator(tile_s, tile_w);
        let (maxx, maxy) = latlon_to_mercator(tile_n, tile_e);
        return get_map(client, base_url, layer_name, crs, [minx, miny, maxx, maxy], (TILE_SIZE, TILE_SIZE)).await;
    }
    let Some(projection) = TileProjection::for_crs(crs) else {
        tracing::warn!("WMS layer={layer_name}: no definition for {crs}");
        return Err(LayerProblem::server("Unsupported map projection", crs));
    };
    // A tile partly outside the projection's area is outside the layer's coverage.
    let plan = projection.plan(z, x, y).ok_or(LayerProblem::NoTilesHere)?;
    let bytes = get_map(client, base_url, layer_name, crs, plan.bbox, (plan.width, plan.height)).await?;
    let source = decode_image(&bytes)
        .map_err(|e| {
            tracing::warn!("WMS layer={layer_name}: undecodable image: {e}");
            LayerProblem::server_message(&bytes, StatusCode::OK, Some(layer_name))
        })?
        .to_rgba8();
    let mut png = Vec::new();
    plan.warp(&source)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| LayerProblem::server("Couldn't draw the tile", e.to_string()))?;
    Ok(png)
}

/// A WMS 1.1.1 `GetMap` image of `bbox` (`min_x, min_y, max_x, max_y` in `crs`).
async fn get_map(
    client: &reqwest::Client,
    base_url: &str,
    layer_name: &str,
    crs: &str,
    bbox: [f64; 4],
    (width, height): (u32, u32),
) -> Result<Vec<u8>, LayerProblem> {
    let [minx, miny, maxx, maxy] = bbox;
    let bbox_str = format!("{minx},{miny},{maxx},{maxy}");
    let (width, height) = (width.to_string(), height.to_string());

    let resp = server_core::response_with_retry(|| {
        client.get(base_url).query(&[
            ("service", "WMS"),
            ("version", "1.1.1"),
            ("request", "GetMap"),
            ("layers", layer_name),
            ("styles", ""),
            ("srs", crs),
            ("bbox", &bbox_str),
            ("width", &width),
            ("height", &height),
            ("format", "image/png"),
            ("transparent", "true"),
        ])
    })
    .await
    .map_err(|e| {
        tracing::warn!("WMS fetch for layer={layer_name} gave up: {e:?}");
        LayerProblem::from(e)
    })?;

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if content_type.contains("xml") || content_type.contains("text") {
        let bytes = read_body(resp, Some(layer_name)).await?;
        let problem = LayerProblem::server_message(&bytes, StatusCode::OK, Some(layer_name));
        tracing::warn!("WMS error for layer={layer_name}: {problem:?}");
        return Err(problem);
    }

    read_body(resp, Some(layer_name)).await
}

/// Read a bounded body, including service exceptions sent with an HTTP error.
async fn read_body(
    mut resp: reqwest::Response,
    layer: Option<&str>,
) -> Result<Vec<u8>, LayerProblem> {
    let status = resp.status();
    let oversized = || LayerProblem::server("Tile exceeds the size limit", "");
    let length = resp.content_length().unwrap_or_default();
    if length > MAX_TILE_BYTES as u64 {
        return Err(oversized());
    }
    let mut body = Vec::with_capacity(length as usize);
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        tracing::warn!("tile body read failed: {e}");
        LayerProblem::Network
    })? {
        if chunk.len() > MAX_TILE_BYTES - body.len() {
            return Err(oversized());
        }
        body.extend_from_slice(&chunk);
    }
    if !status.is_success() || status == StatusCode::NO_CONTENT {
        return Err(LayerProblem::server_message(&body, status, layer));
    }
    Ok(body)
}

pub(crate) fn xyz_to_quadkey(z: u32, x: u32, y: u32) -> String {
    let mut quadkey = String::with_capacity(z as usize);
    for i in (1..=z).rev() {
        let mut digit = 0u8;
        let mask = 1u32 << (i - 1);
        if (x & mask) != 0 { digit += 1; }
        if (y & mask) != 0 { digit += 2; }
        quadkey.push((b'0' + digit) as char);
    }
    quadkey
}

pub(super) async fn fetch_xyz_tile(
    client: &reqwest::Client,
    url_template: &str,
    z: u32, x: u32, y: u32,
) -> Result<Vec<u8>, LayerProblem> {
    let url = url_template
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string())
        .replace("{q}", &xyz_to_quadkey(z, x, y));

    let resp = match server_core::response_with_retry(|| {
        client.get(&url).header("User-Agent", "Mozilla/5.0")
    })
    .await
    {
        Ok(resp) => resp,
        // Apple rejects an expired access key with 403. Nudge the token refresher
        // so the next render picks up a fresh key (the background timer alone
        // leaves a stale window after sleep or a missed refresh).
        Err(server_core::FetchError::Forbidden) if url.contains("apple-mapkit") => {
            super::auth_rejected();
            tracing::warn!("Apple tile 403 (stale access key); requested a token refresh");
            return Err(LayerProblem::Forbidden);
        }
        Err(e) => {
            tracing::warn!("XYZ fetch for {url} gave up: {e:?}");
            return Err(e.into());
        }
    };

    read_body(resp, None).await
}

pub(super) async fn fetch_arcgis_tile(
    client: &reqwest::Client,
    base_url: &str,
    service_name: &str,
    z: u32, x: u32, y: u32,
) -> Result<Vec<u8>, LayerProblem> {
    let url = format!("{base_url}/{service_name}/MapServer/tile/{z}/{y}/{x}");

    let resp = server_core::response_with_retry(|| client.get(&url))
        .await
        .map_err(|e| {
            tracing::warn!("ArcGIS fetch for {url} gave up: {e:?}");
            LayerProblem::from(e)
        })?;

    read_body(resp, None).await
}
