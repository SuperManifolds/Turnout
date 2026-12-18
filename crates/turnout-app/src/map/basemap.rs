//! The base map under the overlays: CARTO's Positron (`light_all`) or Dark
//! Matter (`dark_all`) raster tiles, fetched straight from CARTO with
//! Turnout's key. Builds without a key draw `OpenFreeMap`'s Positron or Dark
//! style, which the ORM server renders (`/basemap/{theme}/...`). With neither
//! the map draws a placeholder grid.

use super::layer::{
    BASE_IN_FLIGHT, Layer, LayerKey, ORM_MAX_ZOOM, ORM_TILE_SIZE, Origin, RASTER_TILE_SIZE,
    UrlTemplate, grid,
};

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
/// Shown under the map while `OpenFreeMap` tiles are drawn, as its terms ask.
const OPENFREEMAP_ATTRIBUTION: &[&str] = &[
    "OpenFreeMap",
    "© OpenMapTiles",
    "© OpenStreetMap contributors",
];
/// Pixel width of a rendered `OpenFreeMap` tile, the ORM server's tile size.
const RENDERED_TILE_PX: u32 = 512;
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
    /// `OpenFreeMap`'s styles rendered by the ORM server on `port`.
    Rendered { dark: bool, port: u16 },
    /// No base map: the theme background.
    None,
}

impl BaseMap {
    /// CARTO with the compiled-in key, or without one `OpenFreeMap` from the ORM
    /// server on `port`. Without either, CARTO with no key: the placeholder.
    #[must_use]
    pub fn for_theme(dark: bool, port: Option<u16>) -> Self {
        Self::choose(dark, port, CARTO_API_KEY)
    }

    fn choose(dark: bool, port: Option<u16>, key: &str) -> Self {
        match port {
            Some(port) if key.is_empty() => BaseMap::Rendered { dark, port },
            _ => BaseMap::Carto {
                dark,
                key: key.to_owned(),
            },
        }
    }

    /// Whether the base map is the dark style.
    #[must_use]
    pub fn is_dark(&self) -> bool {
        match self {
            BaseMap::Carto { dark, .. } | BaseMap::Rendered { dark, .. } => *dark,
            BaseMap::None => false,
        }
    }

    /// The tile layer, or `None` when there is nothing to fetch (no base map,
    /// or CARTO without a key).
    #[must_use]
    pub fn layer(&self) -> Option<Layer> {
        match self {
            BaseMap::Carto { dark, key } if !key.is_empty() => Some(carto_layer(*dark, key)),
            BaseMap::Rendered { dark, port } => Some(rendered_layer(*dark, *port)),
            BaseMap::Carto { .. } | BaseMap::None => None,
        }
    }

    /// Whether the map shows the placeholder grid instead: CARTO was chosen but
    /// no key is available.
    #[must_use]
    pub fn unavailable(&self) -> bool {
        matches!(self, BaseMap::Carto { key, .. } if key.is_empty())
    }
}

fn carto_layer(dark: bool, key: &str) -> Layer {
    let style = if dark { "dark_all" } else { "light_all" };
    Layer {
        key: LayerKey::Base,
        url: UrlTemplate::Carto {
            style,
            key: key.to_owned(),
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
        newest_first: false,
        attribution: CARTO_ATTRIBUTION,
    }
}

/// `OpenFreeMap` from the ORM server: 512 px tiles at `@1x`, like the rail
/// overlay's, cached on disk like CARTO's.
fn rendered_layer(dark: bool, port: u16) -> Layer {
    let theme = if dark { "dark" } else { "light" };
    Layer {
        key: LayerKey::Base,
        url: UrlTemplate::BaseMap { port, theme },
        origin: Origin::BaseMap,
        grid: grid(ORM_TILE_SIZE, ORM_MAX_ZOOM, None),
        standard_px: RENDERED_TILE_PX,
        sharp_px: None,
        opacity: 1.0,
        visible: true,
        revision: 0,
        previous_revision: None,
        max_in_flight: BASE_IN_FLIGHT,
        newest_first: true,
        attribution: OPENFREEMAP_ATTRIBUTION,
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
    use turnout_core::tile_cover::TileId;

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

    #[test]
    fn a_rendered_base_map_asks_the_orm_server_for_its_theme() {
        let url = |dark| {
            BaseMap::Rendered { dark, port: 17854 }
                .layer()
                .expect("a rendered base map is a layer")
                .url
                .url(TileId { z: 3, x: 1, y: 2 }, 1)
        };
        assert_eq!(url(false), "http://127.0.0.1:17854/basemap/light/3/2/1.png");
        assert_eq!(url(true), "http://127.0.0.1:17854/basemap/dark/3/2/1.png");
        assert!(
            BaseMap::Rendered {
                dark: true,
                port: 1
            }
            .is_dark()
        );
        assert!(
            !BaseMap::Rendered {
                dark: true,
                port: 1
            }
            .unavailable()
        );
    }

    #[test]
    fn a_key_picks_carto_and_no_key_the_rendered_base_map() {
        assert_eq!(
            BaseMap::choose(true, Some(17854), ""),
            BaseMap::Rendered {
                dark: true,
                port: 17854
            }
        );
        assert_eq!(
            BaseMap::choose(false, Some(17854), "k1"),
            BaseMap::Carto {
                dark: false,
                key: "k1".into()
            }
        );
        assert!(BaseMap::choose(false, None, "").unavailable());
    }
}
