//! The base map under the overlays: CARTO's Positron (`light_all`) or Dark
//! Matter (`dark_all`) raster tiles, fetched straight from CARTO with
//! Turnout's key. Without a key the map draws a placeholder grid.

use super::layer::{BASE_IN_FLIGHT, Layer, LayerKey, Origin, RASTER_TILE_SIZE, UrlTemplate, grid};

/// The CARTO key baked in at compile time from the `CARTO_API_KEY` CI secret.
/// Empty in local builds, which then show the placeholder.
pub const CARTO_API_KEY: &str = match option_env!("CARTO_API_KEY") {
    Some(key) => key,
    None => "",
};
/// Deepest level CARTO serves.
pub const CARTO_MAX_ZOOM: u8 = 20;
/// Shown under the map while CARTO tiles are drawn.
const CARTO_ATTRIBUTION: &[&str] = &["© OpenStreetMap contributors", "© CARTO"];
/// The text over the placeholder grid.
pub const UNAVAILABLE_TEXT: &str = "Base map unavailable";
/// CARTO marks its watermark responses with this `ETag` prefix.
const WATERMARK_ETAG_PREFIX: &str = "wm-";

/// CARTO's "API KEY REQUIRED" watermark tiles (light and dark), by body length
/// and FNV-1a 64 hash. Recorded in `tests/fixtures/carto-watermark-*.png`.
const WATERMARKS: [(usize, u64); 2] =
    [(2049, 0x5855_d48e_0233_7664), (2513, 0xfcd0_262c_8328_164b)];

/// Which base map is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseMap {
    /// CARTO raster tiles, dark for a dark app theme.
    Carto { dark: bool, key: String },
    /// No base map: the theme background.
    None,
}

impl BaseMap {
    /// CARTO with the compiled-in key.
    #[must_use]
    pub fn carto(dark: bool) -> Self {
        BaseMap::Carto {
            dark,
            key: CARTO_API_KEY.to_owned(),
        }
    }

    /// The tile layer, or `None` when there is nothing to fetch (no base map,
    /// or CARTO without a key).
    #[must_use]
    pub fn layer(&self) -> Option<Layer> {
        let BaseMap::Carto { dark, key } = self else {
            return None;
        };
        if key.is_empty() {
            return None;
        }
        let style = if *dark { "dark_all" } else { "light_all" };
        Some(Layer {
            key: LayerKey::Base,
            url: UrlTemplate::Carto {
                style,
                key: key.clone(),
            },
            origin: Origin::BaseMap,
            grid: grid(RASTER_TILE_SIZE, CARTO_MAX_ZOOM, None),
            standard_px: 256,
            sharp_px: Some(512),
            opacity: 1.0,
            visible: true,
            revision: 0,
            previous_revision: None,
            max_in_flight: BASE_IN_FLIGHT,
            attribution: CARTO_ATTRIBUTION,
        })
    }

    /// Whether the map shows the placeholder grid instead: CARTO was chosen but
    /// no key is available.
    #[must_use]
    pub fn unavailable(&self) -> bool {
        matches!(self, BaseMap::Carto { key, .. } if key.is_empty())
    }
}

/// Whether a CARTO response is the watermark tile CARTO sends instead of map
/// tiles (no key, a revoked key or an exhausted quota).
#[must_use]
pub fn is_watermark(body: &[u8], etag: Option<&str>) -> bool {
    if etag.is_some_and(|tag| tag.trim_matches('"').starts_with(WATERMARK_ETAG_PREFIX)) {
        return true;
    }
    WATERMARKS
        .iter()
        .any(|&(len, hash)| body.len() == len && fnv1a64(body) == hash)
}

/// 64-bit FNV-1a, enough to recognise a known body without a crypto hash.
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(PRIME))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: &[u8] = include_bytes!("../../tests/fixtures/carto-watermark-light.png");
    const DARK: &[u8] = include_bytes!("../../tests/fixtures/carto-watermark-dark.png");

    #[test]
    fn recorded_watermarks_are_recognised_by_body() {
        assert!(is_watermark(LIGHT, None));
        assert!(is_watermark(DARK, None));
        assert!(is_watermark(LIGHT, Some("\"anything\"")));
    }

    #[test]
    fn watermark_etags_are_recognised() {
        assert!(is_watermark(b"png", Some("\"wm-da89c20e77c1-light\"")));
        assert!(!is_watermark(b"png", Some("\"martin-20261118-01\"")));
    }

    #[test]
    fn other_tiles_of_the_same_size_are_not_watermarks() {
        let mut body = LIGHT.to_vec();
        body[100] ^= 0xff;
        assert!(!is_watermark(&body, None));
    }

    #[test]
    fn an_empty_key_has_no_layer_and_shows_the_placeholder() {
        let base = BaseMap::Carto {
            dark: false,
            key: String::new(),
        };
        assert!(base.layer().is_none());
        assert!(base.unavailable());
        assert!(!BaseMap::None.unavailable());
    }

    #[test]
    fn the_theme_picks_the_style() {
        let style = |dark| match (BaseMap::Carto {
            dark,
            key: "k".into(),
        })
        .layer()
        {
            Some(Layer {
                url: UrlTemplate::Carto { style, .. },
                ..
            }) => style,
            other => panic!("unexpected layer {other:?}"),
        };
        assert_eq!(style(false), "light_all");
        assert_eq!(style(true), "dark_all");
    }
}
