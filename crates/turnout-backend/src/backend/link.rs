//! Working out what kind of map service a pasted link is.

use crate::{wms, wmts};

/// Placeholders that make a link an XYZ tile template.
const XYZ_PLACEHOLDERS: [&str; 3] = ["{z}", "{x}", "{y}"];
/// The placeholder of a quadkey (Bing) tile template.
const QUADKEY_PLACEHOLDER: &str = "{q}";
/// The path part every `ArcGIS` REST services URL has.
const ARCGIS_SERVICES_PATH: &str = "/rest/services";

/// The kind of map service a link points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// A tile template with `{z}`/`{x}`/`{y}` or `{q}` placeholders.
    Xyz,
    /// An `ArcGIS` REST services folder.
    ArcGis,
    /// A WMTS service (it answered `GetCapabilities` with layers).
    Wmts,
    /// A WMS service (it answered `GetCapabilities` with layers).
    Wms,
    /// None of these.
    Unknown,
}

/// The kind a link's text alone shows, without asking the server.
pub(crate) fn kind_from_text(url: &str) -> Option<LinkKind> {
    let lower = url.to_ascii_lowercase();
    if XYZ_PLACEHOLDERS.iter().all(|p| lower.contains(p)) || lower.contains(QUADKEY_PLACEHOLDER) {
        return Some(LinkKind::Xyz);
    }
    lower
        .contains(ARCGIS_SERVICES_PATH)
        .then_some(LinkKind::ArcGis)
}

/// The kind of `url`: from its text when that shows it, otherwise by asking
/// it for WMTS, then WMS capabilities.
pub(crate) async fn probe(url: &str) -> LinkKind {
    if let Some(kind) = kind_from_text(url) {
        return kind;
    }
    if wmts::get_capabilities(url)
        .await
        .is_ok_and(|layers| !layers.is_empty())
    {
        return LinkKind::Wmts;
    }
    if wms::get_capabilities(url)
        .await
        .is_ok_and(|layers| !layers.is_empty())
    {
        return LinkKind::Wms;
    }
    LinkKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_and_arcgis_folders_are_known_from_their_text() {
        assert_eq!(
            kind_from_text("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
            Some(LinkKind::Xyz)
        );
        assert_eq!(
            kind_from_text("https://ecn.t0.tiles.virtualearth.net/tiles/a{q}?g=1"),
            Some(LinkKind::Xyz)
        );
        assert_eq!(
            kind_from_text("https://services.arcgis.com/rail/ArcGIS/rest/services"),
            Some(LinkKind::ArcGis)
        );
        assert_eq!(kind_from_text("https://kaart.maaamet.ee/wms/alus"), None);
    }
}
