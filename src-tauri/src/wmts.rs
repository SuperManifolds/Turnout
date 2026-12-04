use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Serialize;

use crate::server_core::USER_AGENT;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WmtsLayerInfo {
    pub identifier: String,
    pub title: String,
    pub tile_url: String,
}

pub async fn get_capabilities(base_url: &str) -> Result<Vec<WmtsLayerInfo>, String> {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    let url = format!("{base_url}{sep}service=WMTS&request=GetCapabilities");

    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("WMTS server returned HTTP {}", resp.status()));
    }

    let xml = resp.text().await.map_err(|e| format!("Read error: {e}"))?;
    parse_capabilities(&xml, base_url)
}

/// EPSG codes of the Web Mercator projection Turnout's tiles use, including the
/// deprecated and ESRI aliases servers still advertise.
const WEB_MERCATOR_CODES: &[&str] = &["3857", "900913", "3785", "102100", "102113"];

/// A layer as the capabilities list it, before a tile matrix set is chosen.
#[derive(Default)]
struct RawLayer {
    identifier: Option<String>,
    title: Option<String>,
    template: Option<String>,
    format: Option<String>,
    matrix_sets: Vec<String>,
}

/// A `Contents/TileMatrixSet` definition: its projection and its matrix identifiers.
#[derive(Default)]
struct MatrixSetDef {
    identifier: String,
    crs: String,
    well_known_scale_set: String,
    matrices: Vec<String>,
}

fn parse_capabilities(xml: &str, base_url: &str) -> Result<Vec<WmtsLayerInfo>, String> {
    let (raw_layers, defs) = read_capabilities(xml);
    if raw_layers.is_empty() {
        return Err("No layers found in WMTS capabilities".into());
    }
    let defs: std::collections::HashMap<&str, &MatrixSetDef> =
        defs.iter().map(|d| (d.identifier.as_str(), d)).collect();

    let mut skipped_crs = std::collections::BTreeSet::new();
    let layers: Vec<WmtsLayerInfo> = raw_layers
        .into_iter()
        .filter_map(|raw| {
            let identifier = raw.identifier?;
            let set = match choose_matrix_set(&raw.matrix_sets, &defs) {
                MatrixChoice::Set(set) => Some(set),
                MatrixChoice::Unnamed => None,
                MatrixChoice::Unusable => {
                    skipped_crs.extend(
                        raw.matrix_sets.iter().filter_map(|s| defs.get(s.as_str())).map(|d| d.crs.clone()),
                    );
                    return None;
                }
            };
            let def = set.as_deref().and_then(|s| defs.get(s).copied());
            let tile_url =
                build_tile_url(base_url, &identifier, raw.template.as_deref(), set.as_deref(), def, raw.format.as_deref());
            let title = raw.title.unwrap_or_else(|| identifier.clone());
            Some(WmtsLayerInfo { identifier, title, tile_url })
        })
        .collect();

    if layers.is_empty() {
        let offered: Vec<_> = skipped_crs.into_iter().collect();
        return Err(format!(
            "This WMTS has no Web Mercator (EPSG:3857) tile matrix set, which Turnout's map uses. It offers: {}",
            offered.join(", ")
        ));
    }
    Ok(layers)
}

/// The tile matrix set a layer's tiles are requested in.
enum MatrixChoice {
    /// The layer's first Web Mercator set, or an unknown set used as named.
    Set(String),
    /// The layer names no set; the URL uses the default.
    Unnamed,
    /// Every set the layer names is a known non-Mercator projection, so its tiles
    /// can't line up with the map.
    Unusable,
}

/// Picks a layer's first Web Mercator set. A set without a definition is judged by
/// its name, and when no set is recognised but some are undefined, the first one is
/// used as named.
fn choose_matrix_set(linked: &[String], defs: &std::collections::HashMap<&str, &MatrixSetDef>) -> MatrixChoice {
    let Some(first) = linked.first() else { return MatrixChoice::Unnamed };
    let mercator = linked.iter().find(|s| match defs.get(s.as_str()) {
        Some(def) => def.is_web_mercator(),
        None => names_web_mercator(s),
    });
    match mercator {
        Some(set) => MatrixChoice::Set(set.clone()),
        None if linked.iter().all(|s| defs.contains_key(s.as_str())) => MatrixChoice::Unusable,
        None => MatrixChoice::Set(first.clone()),
    }
}

impl MatrixSetDef {
    fn is_web_mercator(&self) -> bool {
        names_web_mercator(&self.crs) || self.well_known_scale_set.to_ascii_lowercase().contains("googlemaps")
    }

    /// The `{TileMatrix}` value for zoom `z` when the identifiers are a shared
    /// prefix plus the zoom level (`0`..`n`, or `EPSG:900913:0`..), else `None`.
    fn zoom_template(&self) -> Option<String> {
        let first = self.matrices.first()?;
        let prefix = first.strip_suffix('0')?;
        self.matrices
            .iter()
            .enumerate()
            .all(|(z, id)| id.strip_prefix(prefix) == Some(&z.to_string()))
            .then(|| format!("{prefix}{{z}}"))
    }
}

/// Whether a CRS or matrix set name is Web Mercator: an EPSG code in
/// [`WEB_MERCATOR_CODES`] at its end (`EPSG:3857`, `urn:ogc:def:crs:EPSG:6.3:3857`)
/// or a Google Maps compatible name.
fn names_web_mercator(name: &str) -> bool {
    let code = name.rsplit([':', '/']).next().unwrap_or(name);
    WEB_MERCATOR_CODES.contains(&code) || name.to_ascii_lowercase().contains("googlemaps")
}

/// The layers and tile matrix set definitions in a WMTS capabilities document.
fn read_capabilities(xml: &str) -> (Vec<RawLayer>, Vec<MatrixSetDef>) {
    let mut reader = Reader::from_str(xml);
    let mut layers = Vec::new();
    let mut defs = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut text_buf = String::new();
    let mut layer: Option<RawLayer> = None;
    let mut def: Option<MatrixSetDef> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = open_tag(e, &path, &mut layer, &mut def);
                path.push(tag);
                text_buf.clear();
            }
            // A self-closing tag has no End event, so it never joins `path`.
            Ok(Event::Empty(ref e)) => {
                open_tag(e, &path, &mut layer, &mut def);
            }
            Ok(Event::End(ref e)) => {
                let tag = local_name(e.local_name().as_ref());
                let text = text_buf.trim().to_string();
                let parent = path.iter().rev().nth(1).map(String::as_str);
                match (tag.as_str(), parent) {
                    ("Layer", Some("Contents")) => layers.extend(layer.take()),
                    ("TileMatrixSet", Some("Contents")) => defs.extend(def.take()),
                    _ => {
                        if let Some(cur) = layer.as_mut() {
                            read_layer_field(cur, &tag, parent, text);
                        } else if let Some(cur) = def.as_mut() {
                            read_matrix_set_field(cur, &tag, parent, text);
                        }
                    }
                }
                path.pop();
                text_buf.clear();
            }
            Ok(Event::Text(ref e)) => {
                if let Ok(s) = e.unescape() {
                    text_buf.push_str(&s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (layers, defs)
}

fn local_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_string()
}

/// Handles an opening tag: starts a layer or matrix set definition directly under
/// `Contents`, and reads a layer's tile `ResourceURL`. Returns the tag's local name.
fn open_tag(
    e: &quick_xml::events::BytesStart,
    path: &[String],
    layer: &mut Option<RawLayer>,
    def: &mut Option<MatrixSetDef>,
) -> String {
    let tag = local_name(e.local_name().as_ref());
    let in_contents = path.last().map(String::as_str) == Some("Contents");
    match tag.as_str() {
        "Layer" if in_contents => *layer = Some(RawLayer::default()),
        "TileMatrixSet" if in_contents => *def = Some(MatrixSetDef::default()),
        "ResourceURL" => {
            if let Some(cur) = layer.as_mut() {
                let attrs = xml_attrs(e);
                if attrs.get("resourceType").map(String::as_str) == Some("tile") {
                    cur.template = attrs.get("template").cloned();
                    if cur.format.is_none() {
                        cur.format = attrs.get("format").cloned();
                    }
                }
            }
        }
        _ => {}
    }
    tag
}

fn read_layer_field(layer: &mut RawLayer, tag: &str, parent: Option<&str>, text: String) {
    match (tag, parent) {
        ("Identifier", Some("Layer")) => layer.identifier = Some(text),
        ("Title", Some("Layer")) if layer.title.is_none() => layer.title = Some(text),
        ("TileMatrixSet", Some("TileMatrixSetLink")) => layer.matrix_sets.push(text),
        ("Format", _) if layer.format.is_none() => layer.format = Some(text),
        _ => {}
    }
}

fn read_matrix_set_field(def: &mut MatrixSetDef, tag: &str, parent: Option<&str>, text: String) {
    match (tag, parent) {
        ("Identifier", Some("TileMatrixSet")) => def.identifier = text,
        ("SupportedCRS", Some("TileMatrixSet")) => def.crs = text,
        ("WellKnownScaleSet", Some("TileMatrixSet")) => def.well_known_scale_set = text,
        ("Identifier", Some("TileMatrix")) => def.matrices.push(text),
        _ => {}
    }
}

fn build_tile_url(
    base_url: &str,
    layer: &str,
    template: Option<&str>,
    tms: Option<&str>,
    def: Option<&MatrixSetDef>,
    format: Option<&str>,
) -> String {
    let matrix = def.and_then(MatrixSetDef::zoom_template).unwrap_or_else(|| "{z}".to_owned());
    let tms = tms.unwrap_or("GoogleMapsCompatible");
    if let Some(tpl) = template {
        return tpl
            .replace("{TileMatrixSet}", tms)
            .replace("{TileMatrix}", &matrix)
            .replace("{TileCol}", "{x}")
            .replace("{TileRow}", "{y}")
            .replace("{style}", "default")
            .replace("{Style}", "default");
    }

    let format = format.unwrap_or("image/png");
    let sep = if base_url.contains('?') { '&' } else { '?' };
    format!(
        "{base_url}{sep}service=WMTS&request=GetTile&version=1.0.0\
         &layer={layer}&style=default&tilematrixset={tms}\
         &tilematrix={matrix}&tilerow={{y}}&tilecol={{x}}&format={format}"
    )
}

fn xml_attrs(e: &quick_xml::events::BytesStart) -> std::collections::HashMap<String, String> {
    e.attributes()
        .filter_map(Result::ok)
        .map(|a| (
            String::from_utf8_lossy(a.key.as_ref()).to_string(),
            String::from_utf8_lossy(&a.value).to_string(),
        ))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_restful() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1">
  <Contents>
    <Layer>
      <ows:Title>Elevation</ows:Title>
      <ows:Identifier>elevation</ows:Identifier>
      <Style isDefault="true"><ows:Identifier>default</ows:Identifier></Style>
      <TileMatrixSetLink><TileMatrixSet>GoogleMapsCompatible</TileMatrixSet></TileMatrixSetLink>
      <ResourceURL format="image/png" resourceType="tile"
        template="https://tiles.example.com/elevation/{TileMatrix}/{TileCol}/{TileRow}.png"/>
    </Layer>
  </Contents>
</Capabilities>"#;
        let layers = parse_capabilities(xml, "https://example.com/wmts").expect("parse");
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].identifier, "elevation");
        assert_eq!(layers[0].title, "Elevation");
        assert_eq!(layers[0].tile_url, "https://tiles.example.com/elevation/{z}/{x}/{y}.png");
    }

    #[test]
    fn test_parse_kvp_fallback() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1">
  <Contents>
    <Layer>
      <ows:Title>Ortho</ows:Title>
      <ows:Identifier>ortho</ows:Identifier>
      <Format>image/jpeg</Format>
      <TileMatrixSetLink><TileMatrixSet>EPSG:3857</TileMatrixSet></TileMatrixSetLink>
    </Layer>
  </Contents>
</Capabilities>"#;
        let layers = parse_capabilities(xml, "https://maps.example.com/wmts").expect("parse");
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].identifier, "ortho");
        assert!(layers[0].tile_url.contains("service=WMTS"));
        assert!(layers[0].tile_url.contains("layer=ortho"));
        assert!(layers[0].tile_url.contains("format=image/jpeg"));
        assert!(layers[0].tile_url.contains("{z}"));
    }

    /// A capabilities document shaped like Maa-amet's (kaart.maaamet.ee): layers link
    /// the Estonian grid (LEST, EPSG:3301) first and Web Mercator (GMC) second.
    fn two_grid_capabilities(foto_sets: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1">
  <Contents>
    <Layer>
      <ows:Title>Ortofoto</ows:Title>
      <ows:Identifier>foto</ows:Identifier>
      {foto_sets}
      <ResourceURL format="image/jpeg" resourceType="tile"
        template="https://tiles.maaamet.ee/tm/wmts/1.0.0/foto/default/{{TileMatrixSet}}/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.jpg"/>
    </Layer>
    <Layer>
      <ows:Title>Topo</ows:Title>
      <ows:Identifier>topo</ows:Identifier>
      <TileMatrixSetLink><TileMatrixSet>LEST</TileMatrixSet></TileMatrixSetLink>
      <ResourceURL format="image/png" resourceType="tile"
        template="https://tiles.maaamet.ee/tm/wmts/1.0.0/topo/default/{{TileMatrixSet}}/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.png"/>
    </Layer>
    <TileMatrixSet>
      <ows:Identifier>LEST</ows:Identifier>
      <ows:SupportedCRS>urn:ogc:def:crs:EPSG:6.3:3301</ows:SupportedCRS>
      <TileMatrix><ows:Identifier>0</ows:Identifier></TileMatrix>
    </TileMatrixSet>
    <TileMatrixSet>
      <ows:Identifier>GMC</ows:Identifier>
      <ows:SupportedCRS>urn:ogc:def:crs:EPSG:6.3:3857</ows:SupportedCRS>
      <TileMatrix><ows:Identifier>0</ows:Identifier></TileMatrix>
      <TileMatrix><ows:Identifier>1</ows:Identifier></TileMatrix>
    </TileMatrixSet>
  </Contents>
</Capabilities>"#
        )
    }

    #[test]
    fn picks_the_web_mercator_matrix_set_and_fills_it_into_the_template() {
        let sets = "<TileMatrixSetLink><TileMatrixSet>LEST</TileMatrixSet></TileMatrixSetLink>\
                    <TileMatrixSetLink><TileMatrixSet>GMC</TileMatrixSet></TileMatrixSetLink>";
        let layers = parse_capabilities(&two_grid_capabilities(sets), "https://tiles.maaamet.ee/tm/wmts").expect("parse");
        assert_eq!(layers.len(), 1, "topo only has the Estonian grid");
        assert_eq!(layers[0].identifier, "foto");
        assert_eq!(layers[0].tile_url, "https://tiles.maaamet.ee/tm/wmts/1.0.0/foto/default/GMC/{z}/{y}/{x}.jpg");
    }

    #[test]
    fn a_server_without_web_mercator_names_what_it_offers() {
        let sets = "<TileMatrixSetLink><TileMatrixSet>LEST</TileMatrixSet></TileMatrixSetLink>";
        let err = parse_capabilities(&two_grid_capabilities(sets), "https://tiles.maaamet.ee/tm/wmts")
            .expect_err("no layer has a Web Mercator set");
        assert!(err.contains("EPSG:3857") && err.contains("3301"), "{err}");
    }

    #[test]
    fn prefixed_matrix_identifiers_keep_their_prefix() {
        let xml = r#"<Capabilities xmlns:ows="http://www.opengis.net/ows/1.1"><Contents>
    <Layer>
      <ows:Identifier>osm</ows:Identifier>
      <TileMatrixSetLink><TileMatrixSet>EPSG:900913</TileMatrixSet></TileMatrixSetLink>
    </Layer>
    <TileMatrixSet>
      <ows:Identifier>EPSG:900913</ows:Identifier>
      <ows:SupportedCRS>urn:ogc:def:crs:EPSG::900913</ows:SupportedCRS>
      <TileMatrix><ows:Identifier>EPSG:900913:0</ows:Identifier></TileMatrix>
      <TileMatrix><ows:Identifier>EPSG:900913:1</ows:Identifier></TileMatrix>
    </TileMatrixSet>
  </Contents></Capabilities>"#;
        let layers = parse_capabilities(xml, "https://geo.example.com/gwc/service/wmts").expect("parse");
        assert!(layers[0].tile_url.contains("tilematrixset=EPSG:900913&tilematrix=EPSG:900913:{z}&"), "{}", layers[0].tile_url);
    }

    #[test]
    fn test_empty_capabilities() {
        let xml = r#"<?xml version="1.0"?><Capabilities><Contents></Contents></Capabilities>"#;
        assert!(parse_capabilities(xml, "https://example.com").is_err());
    }
}
