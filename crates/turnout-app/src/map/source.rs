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
pub fn decode(bytes: &[u8]) -> Result<Arc<RenderImage>, TileError> {
    let mut pixels = image::load_from_memory(bytes)
        .map_err(|e| TileError::Decode(e.to_string()))?
        .into_rgba8();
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
        let image = decode(&png([255, 0, 0, 128], 2)).expect("decodes");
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
        assert!(matches!(decode(&bytes), Err(TileError::Decode(_))));
    }

    #[test]
    fn server_errors_retry_and_client_errors_do_not() {
        assert!(TileError::Status(500).retryable());
        assert!(TileError::Status(504).retryable());
        assert!(!TileError::Status(400).retryable());
        assert!(!TileError::Watermark.retryable());
    }
}
