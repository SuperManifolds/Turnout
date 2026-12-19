//! The layers the map draws, bottom to top: the base map, the map sources
//! (overlay groups) and the rail overlay (ORM), and the URL of each tile.

use gpui::SharedString;
use turnout_core::tile_budget::{LayerDemand, LayerPriority};
use turnout_core::tile_cover::{TileGrid, TileId};

/// ORM and the rendered base serve 512 px tiles. At high density the map
/// can draw the next native level at 256 logical px without another renderer.
pub const ORM_TILE_SIZE: f64 = 512.0;
/// Logical size of map source and base map tiles.
pub const RASTER_TILE_SIZE: f64 = 256.0;
/// Deepest level the ORM server renders natively.
pub const ORM_MAX_ZOOM: u8 = 19;
/// Deepest level map sources serve.
pub const GROUP_MAX_ZOOM: u8 = 22;
/// Opacity of the rail overlay over the base map.
pub const ORM_OPACITY: f32 = 0.85;
/// Keep the single ORM renderer and its vector downloads fed without
/// letting a burst of unordered HTTP arrivals spread across the view.
const ORM_IN_FLIGHT: usize = 8;
const GROUP_IN_FLIGHT: usize = 6;
pub(crate) const BASE_IN_FLIGHT: usize = 6;
/// Shown under the map for the rail overlay.
const ORM_ATTRIBUTION: &[&str] = &["© OpenRailwayMap", "© OpenStreetMap contributors"];

/// Which layer a tile belongs to. The order is the draw order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LayerKey {
    Base,
    Group(u32),
    Orm,
}

/// Where tiles come from, which decides how they are fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// One of Turnout's own servers on 127.0.0.1.
    Loopback,
    /// The remote base map, cached on disk.
    BaseMap,
}

/// How a tile URL is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlTemplate {
    /// `{z}`, `{x}` and `{y}` replaced, as a map source's tile URL.
    Xyz(String),
    /// The local ORM server: `/{style}/{z}/{y}/{x}@{ratio}x.png?{query}`.
    Orm {
        port: u16,
        style: String,
        query: String,
    },
    /// A CARTO raster style, with `@2x` tiles for ratio 2.
    Carto { style: &'static str, key: String },
    /// The base map the local ORM server renders: `/basemap/{theme}/{z}/{y}/{x}.png`.
    BaseMap { port: u16, theme: &'static str },
}

/// CARTO's tile hosts, spread over by tile position.
const CARTO_HOSTS: [char; 4] = ['a', 'b', 'c', 'd'];

impl UrlTemplate {
    /// The URL of tile `id` at pixel ratio `ratio` (1 or 2).
    #[must_use]
    pub fn url(&self, id: TileId, ratio: u8) -> String {
        match self {
            UrlTemplate::Xyz(template) => template
                .replace("{z}", &id.z.to_string())
                .replace("{x}", &id.x.to_string())
                .replace("{y}", &id.y.to_string()),
            UrlTemplate::Orm { port, style, query } => {
                let path = format!(
                    "http://127.0.0.1:{port}/{style}/{}/{}/{}@{ratio}x.png",
                    id.z, id.y, id.x
                );
                if query.is_empty() {
                    path
                } else {
                    format!("{path}?{query}")
                }
            }
            UrlTemplate::BaseMap { port, theme } => format!(
                "http://127.0.0.1:{port}/basemap/{theme}/{}/{}/{}.png",
                id.z, id.y, id.x
            ),
            UrlTemplate::Carto { style, key } => {
                let host = CARTO_HOSTS[((id.x + id.y) % 4) as usize];
                let scale = if ratio >= 2 { "@2x" } else { "" };
                format!(
                    "https://{host}.basemaps.cartocdn.com/rastertiles/{style}/{}/{}/{}{scale}.png?key={key}",
                    id.z, id.x, id.y
                )
            }
        }
    }
}

/// One layer as the map draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub key: LayerKey,
    pub url: UrlTemplate,
    pub origin: Origin,
    pub grid: TileGrid,
    /// Pixel width of a standard tile.
    pub standard_px: u32,
    /// Pixel width of an `@2x` tile, when the source has them.
    pub sharp_px: Option<u32>,
    pub opacity: f32,
    pub visible: bool,
    /// Bumped when the layer's tiles change. Older tiles stay as fallback until
    /// their replacements arrive.
    pub revision: u64,
    /// The revision before the last bump, whose tiles are still drawn as fallback.
    pub previous_revision: Option<u64>,
    pub max_in_flight: usize,
    /// The server renders the newest request first, so the map sends the
    /// centre's tiles last.
    pub newest_first: bool,
    pub attribution: &'static [&'static str],
}

impl Layer {
    /// The rail overlay from the ORM server on `port` with option `query`.
    #[must_use]
    pub fn orm(port: u16, style: &str, query: &str, visible: bool, opacity: f32) -> Self {
        Self {
            key: LayerKey::Orm,
            url: UrlTemplate::Orm {
                port,
                style: style.to_owned(),
                query: query.to_owned(),
            },
            origin: Origin::Loopback,
            grid: grid(ORM_TILE_SIZE, ORM_MAX_ZOOM, None),
            standard_px: 512,
            sharp_px: None,
            opacity,
            visible,
            revision: 0,
            previous_revision: None,
            max_in_flight: ORM_IN_FLIGHT,
            newest_first: false,
            attribution: ORM_ATTRIBUTION,
        }
    }

    /// A map source (overlay group) serving 256 px tiles from `tile_url`.
    #[must_use]
    pub fn group(group: &GroupTiles) -> Self {
        Self {
            key: LayerKey::Group(group.id),
            url: UrlTemplate::Xyz(group.tile_url.clone()),
            origin: Origin::Loopback,
            grid: grid(RASTER_TILE_SIZE, GROUP_MAX_ZOOM, group.bounds),
            standard_px: 256,
            sharp_px: None,
            opacity: 1.0,
            visible: group.visible,
            revision: group.revision,
            previous_revision: None,
            max_in_flight: GROUP_IN_FLIGHT,
            newest_first: false,
            attribution: &[],
        }
    }

    /// What the layer costs the decoded-tile budget.
    #[must_use]
    pub fn demand(&self) -> LayerDemand {
        LayerDemand {
            grid: self.grid,
            sharp_px: self.sharp_px,
            standard_px: self.standard_px,
            priority: match self.key {
                LayerKey::Base => LayerPriority::Base,
                LayerKey::Group(_) => LayerPriority::Source,
                LayerKey::Orm => LayerPriority::Rail,
            },
        }
    }

    /// The (revision, ratio) pairs whose tiles can stand in for tile `id` at
    /// `ratio`, best first.
    #[must_use]
    pub fn variants(&self, ratio: u8) -> Vec<(u64, u8)> {
        let other = if ratio == 1 { 2 } else { 1 };
        let ratios: &[u8] = if self.sharp_px.is_some() {
            &[ratio, other]
        } else {
            &[1]
        };
        let revisions = std::iter::once(self.revision).chain(self.previous_revision);
        revisions
            .flat_map(|revision| ratios.iter().map(move |&r| (revision, r)))
            .collect()
    }
}

/// A map source as the shell describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupTiles {
    pub id: u32,
    /// `http://127.0.0.1:{port}/{z}/{x}/{y}`.
    pub tile_url: String,
    pub bounds: Option<turnout_core::web_mercator::LngLatBounds>,
    /// Bumped when the group's layers change.
    pub revision: u64,
    pub visible: bool,
}

/// The rail overlay as the shell describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrmPreview {
    pub port: u16,
    /// The style path segment, such as `orm`.
    pub style: String,
    /// `orm_url::encode` of the current options, so the preview shows what the
    /// next copied link would freeze.
    pub query: String,
    pub visible: bool,
}

/// A tile grid of `size` logical px served up to `max_zoom`.
#[must_use]
pub fn grid(
    size: f64,
    max_zoom: u8,
    bounds: Option<turnout_core::web_mercator::LngLatBounds>,
) -> TileGrid {
    TileGrid {
        logical_size: size,
        min_zoom: 0,
        max_native_zoom: max_zoom,
        bounds,
    }
}

/// The attribution line for the visible layers: each credit once, in layer
/// order from the base up.
#[must_use]
pub fn attribution_line(layers: &[Layer]) -> SharedString {
    let mut credits: Vec<&str> = Vec::new();
    for credit in layers
        .iter()
        .filter(|l| l.visible)
        .flat_map(|l| l.attribution.iter().copied())
    {
        if !credits.contains(&credit) {
            credits.push(credit);
        }
    }
    credits.join(" ").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(z: u8, x: u32, y: u32) -> TileId {
        TileId { z, x, y }
    }

    #[test]
    fn orm_urls_put_y_before_x_with_the_ratio_suffix() {
        let template = UrlTemplate::Orm {
            port: 17854,
            style: "orm".into(),
            query: "tracks=usage".into(),
        };
        assert_eq!(
            template.url(id(14, 8529, 5466), 2),
            "http://127.0.0.1:17854/orm/14/5466/8529@2x.png?tracks=usage"
        );
        let bare = UrlTemplate::Orm {
            port: 17854,
            style: "orm".into(),
            query: String::new(),
        };
        assert_eq!(
            bare.url(id(3, 1, 2), 1),
            "http://127.0.0.1:17854/orm/3/2/1@1x.png"
        );
    }

    #[test]
    fn group_urls_fill_the_template() {
        let template = UrlTemplate::Xyz("http://127.0.0.1:17855/{z}/{x}/{y}".into());
        assert_eq!(
            template.url(id(15, 17059, 10931), 1),
            "http://127.0.0.1:17855/15/17059/10931"
        );
    }

    #[test]
    fn carto_urls_carry_the_scale_and_key() {
        let template = UrlTemplate::Carto {
            style: "light_all",
            key: "k1".into(),
        };
        assert_eq!(
            template.url(id(5, 16, 10), 2),
            "https://c.basemaps.cartocdn.com/rastertiles/light_all/5/16/10@2x.png?key=k1"
        );
        assert_eq!(
            template.url(id(5, 17, 10), 1),
            "https://d.basemaps.cartocdn.com/rastertiles/light_all/5/17/10.png?key=k1"
        );
    }

    #[test]
    fn variants_prefer_the_current_revision_and_ratio() {
        let mut base = crate::map::basemap::BaseMap::Carto {
            dark: false,
            key: "k".into(),
        }
        .layer()
        .expect("a keyed CARTO base map is a layer");
        base.revision = 3;
        base.previous_revision = Some(2);
        assert_eq!(base.variants(2), vec![(3, 2), (3, 1), (2, 2), (2, 1)]);
        let mut orm = Layer::orm(17854, "orm", "tracks=usage", true, ORM_OPACITY);
        orm.revision = 3;
        orm.previous_revision = Some(2);
        assert_eq!(
            orm.variants(2),
            vec![(3, 1), (2, 1)],
            "the rail overlay is @1x only"
        );
        let group = Layer::group(&GroupTiles {
            id: 1,
            tile_url: "http://127.0.0.1:17854/{z}/{x}/{y}".into(),
            bounds: None,
            revision: 0,
            visible: true,
        });
        assert_eq!(group.variants(2), vec![(0, 1)]);
    }

    #[test]
    fn attribution_lists_each_credit_once() {
        let base = crate::map::basemap::BaseMap::Carto {
            dark: false,
            key: "k".into(),
        }
        .layer()
        .expect("a keyed CARTO base map is a layer");
        let orm = Layer::orm(17854, "orm", "", true, ORM_OPACITY);
        assert_eq!(
            attribution_line(&[base.clone(), orm.clone()]).as_ref(),
            "© OpenStreetMap contributors © CARTO © OpenRailwayMap"
        );
        assert_eq!(
            attribution_line(&[base]).as_ref(),
            "© OpenStreetMap contributors © CARTO"
        );
        let mut hidden = orm;
        hidden.visible = false;
        assert_eq!(attribution_line(&[hidden]).as_ref(), "");
    }

    #[test]
    fn reference_screens_land_on_their_rungs() {
        use crate::map::basemap::BaseMap;
        use crate::map::view::DEFAULT_VIEW;
        use turnout_core::map_camera::Viewport;
        use turnout_core::tile_budget::{Density, NATIVE_RAIL_BUDGET, Rung, choose_rung};

        let bases = [
            BaseMap::Carto {
                dark: false,
                key: "fixture".into(),
            },
            BaseMap::Rendered {
                dark: false,
                port: 17854,
            },
        ];
        let group = Layer::group(&GroupTiles {
            id: 1,
            tile_url: "http://127.0.0.1:17855/{z}/{x}/{y}".into(),
            bounds: None,
            revision: 0,
            visible: true,
        });
        let orm = Layer::orm(17854, "orm", "tracks=usage", true, ORM_OPACITY);
        let camera = DEFAULT_VIEW.camera();
        for base in bases {
            let base = base.layer().expect("base map");
            let single = [base.demand(), group.demand(), orm.demand()];
            let double = [base.demand(), group.demand(), group.demand(), orm.demand()];
            for (width, height, scale, one) in [
                (1512.0, 982.0, 2.0, Rung::L0),
                (1920.0, 1080.0, 1.0, Rung::L2),
                (2560.0, 1440.0, 1.0, Rung::L2),
                (
                    3008.0,
                    1692.0,
                    2.0,
                    Rung::Floor {
                        rail: Density::Sharp,
                        sources: Density::Half,
                        base: Density::Half,
                    },
                ),
            ] {
                let vp = Viewport { width, height };
                assert_eq!(choose_rung(&camera, vp, scale, &single), one);
            }

            // Logical viewport and scale, then texels per logical pixel for
            // rail, each source and base. Include both meanings of 4K @2x.
            for (width, height, scale, expected) in [
                (1512.0, 982.0, 2.0, [2.0, 2.0, 0.5]),
                (2560.0, 1440.0, 1.0, [1.0, 1.0, 1.0]),
                (3840.0, 2160.0, 1.0, [1.0, 0.5, 0.5]),
                (1920.0, 1080.0, 2.0, [2.0, 1.0, 1.0]),
                (2560.0, 1440.0, 1.5, [2.0, 0.5, 0.5]),
                (2560.0, 1440.0, 2.0, [2.0, 0.5, 0.5]),
                (3008.0, 1692.0, 2.0, [2.0, 0.5, 0.5]),
                (6016.0, 3384.0, 1.0, [1.0, 0.25, 0.25]),
                (3840.0, 2160.0, 1.5, [1.0, 0.5, 0.5]),
                (3840.0, 2160.0, 2.0, [1.0, 0.5, 0.5]),
            ] {
                let vp = Viewport { width, height };
                let rung = choose_rung(&camera, vp, scale, &double);
                assert_ne!(rung, Rung::L4);
                assert!(rung.visible_bytes(&camera, vp, &double) <= NATIVE_RAIL_BUDGET);
                let densities = [&orm, &group, &base].map(|layer| {
                    let sample = rung.sampling(layer.demand());
                    f64::from(sample.ratio) * f64::from(layer.standard_px)
                        / sample.grid.logical_size
                });
                assert_eq!(
                    densities, expected,
                    "{vp:?} at {scale}x with {:?}",
                    base.url
                );
            }
        }
    }
}
