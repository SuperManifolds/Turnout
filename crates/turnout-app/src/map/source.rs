//! Where tiles come from. [`TileSource`] is the seam between the map and the
//! network: the app uses [`super::http::HttpTileSource`], tests use a fake that
//! serves fixture PNGs. Decoding turns PNG or JPEG bytes into the BGRA
//! `RenderImage` GPUI paints.

use std::sync::Arc;

use futures::future::BoxFuture;
use gpui::RenderImage;
use smallvec::smallvec;
use turnout_core::tile_cover::TileId;

use super::layer::{LayerKey, Origin};

/// Same encoded ceiling as the backend's remote raster fetcher. The map gets
/// already rendered tiles (512 px at most), not arbitrary upstream images.
pub(super) const MAX_TILE_BYTES: usize = 2 << 20;
const MAX_DECODE_ALLOC: u64 = 8 << 20;
/// Even incompressible tiles get 10% PNG or JPEG container overhead. Bound
/// retained source bytes to 1.1 times the atlas charge without a second LRU
/// evicting visible tiles. Tiny images need a minimum charge for their headers.
const ENCODED_OVERHEAD_DIVISOR: usize = 10;
pub(super) const MIN_TILE_CHARGE: usize = 1024;

/// One tile to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileRequest {
    pub layer: LayerKey,
    pub id: TileId,
    pub ratio: u8,
    pub url: String,
    pub origin: Origin,
}

/// What a source answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The encoded image.
    Bytes(Vec<u8>),
    /// No tile here (404): draw nothing.
    Empty,
    /// The ORM server dropped the request from its queue (204): ask again.
    Evicted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileError {
    /// An HTTP status other than 200, 204 and 404.
    Status(u16),
    /// The request did not complete.
    Network(String),
    /// The body is not an image.
    Decode(String),
    /// CARTO answered with its watermark instead of a map tile.
    Watermark,
}

impl TileError {
    /// Whether asking again later can help.
    #[must_use]
    pub fn retryable(&self) -> bool {
        match self {
            TileError::Status(status) => *status >= 500 || *status == 429,
            TileError::Network(_) => true,
            TileError::Decode(_) | TileError::Watermark => false,
        }
    }
}

impl std::fmt::Display for TileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TileError::Status(status) => write!(f, "HTTP {status}"),
            TileError::Network(message) => write!(f, "network error: {message}"),
            TileError::Decode(message) => write!(f, "not an image: {message}"),
            TileError::Watermark => f.write_str("the base map answered with its watermark"),
        }
    }
}

/// Fetches tiles. The returned future is executor-agnostic: the map polls it on
/// GPUI's executor, so an implementation that needs tokio spawns onto its own
/// runtime and returns the join handle. Dropping the future cancels the request.
pub trait TileSource: Send + Sync + 'static {
    fn fetch(&self, request: TileRequest) -> BoxFuture<'static, Result<Fetched, TileError>>;
}

/// Decodes PNG or JPEG bytes into a BGRA image, as GPUI's own decoder does.
pub(super) fn decode(bytes: &[u8], edge: u32) -> Result<Arc<RenderImage>, TileError> {
    if bytes.len() > MAX_TILE_BYTES {
        return Err(TileError::Decode("tile body exceeds size limit".into()));
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| TileError::Decode(e.to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(edge);
    limits.max_image_height = Some(edge);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut pixels = reader
        .decode()
        .map_err(|e| TileError::Decode(e.to_string()))?
        .into_rgba8();
    let charge = pixels.as_raw().len().max(MIN_TILE_CHARGE);
    if bytes.len() > charge + charge / ENCODED_OVERHEAD_DIVISOR {
        return Err(TileError::Decode("tile exceeds encoded budget".into()));
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        pixels
    )])))
}

/// Decoded bytes an image holds.
#[must_use]
pub fn image_bytes(image: &RenderImage) -> usize {
    let size = image.size(0);
    (size.width.0.max(0) as usize) * (size.height.0.max(0) as usize) * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(pixel: [u8; 4], size: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(size, size, image::Rgba(pixel));
        let mut out = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    #[test]
    fn decode_swaps_to_bgra_and_keeps_alpha() {
        let image = decode(&png([255, 0, 0, 128], 2), 2).expect("decodes");
        assert_eq!(
            image.as_bytes(0).map(|b| b[..4].to_vec()),
            Some(vec![0, 0, 255, 128])
        );
        assert_eq!(image_bytes(&image), 2 * 2 * 4);
    }

    #[test]
    fn a_corrupt_png_is_a_decode_error() {
        let mut bytes = png([1, 2, 3, 255], 4);
        bytes.truncate(20);
        assert!(matches!(decode(&bytes, 4), Err(TileError::Decode(_))));
    }

    #[test]
    fn a_tile_cannot_outgrow_its_priced_dimensions() {
        let bytes = png([14, 21, 80, 255], 512);
        assert!(matches!(decode(&bytes, 256), Err(TileError::Decode(_))));
        let oversized = vec![0; MAX_TILE_BYTES + 1];
        assert!(matches!(decode(&oversized, 512), Err(TileError::Decode(_))));
    }

    #[test]
    fn an_inflated_tile_body_cannot_pin_excess_encoded_bytes() {
        let mut bytes = png([50, 100, 160, 175], 256);
        bytes.resize(2 * 256 * 256 * 4, 0);
        assert!(matches!(decode(&bytes, 256), Err(TileError::Decode(_))));
    }

    #[test]
    fn jpeg_tiles_decode_to_opaque_bgra() {
        let rgb = image::RgbImage::from_pixel(256, 256, image::Rgb([213, 166, 79]));
        let mut out = std::io::Cursor::new(Vec::new());
        rgb.write_to(&mut out, image::ImageFormat::Jpeg)
            .expect("encode");
        let image = decode(&out.into_inner(), 256).expect("decode");
        let pixel = &image.as_bytes(0).expect("bgra")[..4];
        assert!(pixel[0] < pixel[1] && pixel[1] < pixel[2]);
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn server_errors_retry_and_client_errors_do_not() {
        assert!(TileError::Status(500).retryable());
        assert!(TileError::Status(504).retryable());
        assert!(!TileError::Status(400).retryable());
        assert!(!TileError::Watermark.retryable());
    }
}
