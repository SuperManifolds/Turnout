use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Serialize;

use crate::server_core::USER_AGENT;

#[derive(Debug, Clone, Serialize)]
pub struct WmsLayerInfo {
    pub name: String,
    pub title: String,
    /// The `SRS` tiles are requested in: Web Mercator when the server offers it,
    /// else the first projection Turnout can warp from.
    pub crs: String,
}

/// The projection requested from a server whose capabilities name none.
pub const DEFAULT_CRS: &str = "EPSG:3857";

/// The projection `layer_name` is requested in, read from the server's capabilities.
pub async fn layer_crs(base_url: &str, layer_name: &str) -> Result<String, String> {
    get_capabilities(base_url)
        .await?
        .into_iter()
        .find(|l| l.name == layer_name)
        .map(|l| l.crs)
        .ok_or_else(|| format!("WMS layer {layer_name} isn't in the server's capabilities"))
}

/// A layer as the capabilities nest it. Child layers inherit their parents'
/// projections, as WMS defines.
struct LayerFrame {
    index: usize,
    name: Option<String>,
    title: Option<String>,
    crs: Vec<String>,
}

/// The projection to request a layer in, or `None` when it offers none Turnout can
/// use: Web Mercator first, else the first one with a known definition.
fn choose_crs(offered: &[String]) -> Option<String> {
    if offered.is_empty() {
        return Some(DEFAULT_CRS.to_owned());
    }
    offered
        .iter()
        .find(|c| crate::reproject::is_web_mercator(c))
        .or_else(|| offered.iter().find(|c| crate::reproject::TileProjection::for_crs(c).is_some()))
        .cloned()
}

pub async fn get_capabilities(base_url: &str) -> Result<Vec<WmsLayerInfo>, String> {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    let url = format!("{base_url}{sep}service=WMS&request=GetCapabilities");

    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("WMS server returned HTTP {}", resp.status()));
    }

    let xml = resp.text().await.map_err(|e| format!("Read error: {e}"))?;
    parse_capabilities(&xml)
}

fn parse_capabilities(xml: &str) -> Result<Vec<WmsLayerInfo>, String> {
    let mut reader = Reader::from_str(xml);
    let mut layers = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut text_buf = String::new();

    let mut layer_depth: Vec<LayerFrame> = Vec::new();
    let mut unusable_crs = std::collections::BTreeSet::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "Layer" {
                    let inherited = layer_depth.last().map_or_default(|f| f.crs.clone());
                    // Reserve the parent's position before reading its children.
                    layer_depth.push(LayerFrame {
                        index: layers.len(),
                        name: None,
                        title: None,
                        crs: inherited,
                    });
                    layers.push(None);
                }
                path.push(tag);
                text_buf.clear();
            }
            Ok(Event::End(ref e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                let text = text_buf.trim().to_string();
                let parent = path.iter().rev().nth(1).map(String::as_str);

                match tag.as_str() {
                    "Name" if parent == Some("Layer") => {
                        if let Some(cur) = layer_depth.last_mut() {
                            cur.name = Some(text);
                        }
                    }
                    "Title" if parent == Some("Layer") => {
                        if let Some(cur) = layer_depth.last_mut()
                            && cur.title.is_none()
                        {
                            cur.title = Some(text);
                        }
                    }
                    // WMS 1.1 names projections in SRS (old servers list several in
                    // one element), 1.3 in CRS.
                    "SRS" | "CRS" if parent == Some("Layer") => {
                        if let Some(cur) = layer_depth.last_mut() {
                            cur.crs.extend(text.split_whitespace().map(str::to_owned));
                        }
                    }
                    "Layer" => {
                        if let Some(LayerFrame {
                            index,
                            name: Some(name),
                            title,
                            crs: offered,
                        }) = layer_depth.pop()
                        {
                            match choose_crs(&offered) {
                                Some(crs) => {
                                    layers[index] = Some(WmsLayerInfo {
                                        title: title.unwrap_or_else(|| name.clone()),
                                        name,
                                        crs,
                                    });
                                }
                                None => unusable_crs.extend(offered),
                            }
                        }
                    }
                    _ => {}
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

    let layers: Vec<_> = layers.into_iter().flatten().collect();
    if layers.is_empty() && !unusable_crs.is_empty() {
        let offered: Vec<_> = unusable_crs.into_iter().collect();
        return Err(format!(
            "This WMS offers no projection Turnout can draw: it needs Web Mercator (EPSG:3857) or a \
             projection it can convert, and the server offers {}",
            offered.join(", ")
        ));
    }
    if layers.is_empty() {
        return Err("No layers found in WMS capabilities".into());
    }

    Ok(layers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_capabilities() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<WMS_Capabilities version="1.3.0">
  <Capability>
    <Layer>
      <Title>Root</Title>
      <Layer queryable="1">
        <Name>elevation</Name>
        <Title>Elevation Data</Title>
        <Style><Name>default</Name><Title>Default</Title></Style>
      </Layer>
      <Layer queryable="1">
        <Name>hillshade</Name>
        <Title>Hillshade Gray</Title>
        <Style><Name>raster</Name><Title>Raster</Title></Style>
      </Layer>
    </Layer>
  </Capability>
</WMS_Capabilities>"#;
        let layers = parse_capabilities(xml).expect("parse");
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].name, "elevation");
        assert_eq!(layers[0].title, "Elevation Data");
        assert_eq!(layers[1].name, "hillshade");
        assert_eq!(layers[1].title, "Hillshade Gray");
    }

    /// A WMS 1.1.1 document shaped like Maa-amet's fotokaart service: the root layer
    /// names the projections and the named layers inherit them.
    fn root_srs_capabilities(root_srs: &str, child_srs: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<WMT_MS_Capabilities version="1.1.1">
  <Capability>
    <Layer>
      <Title>Fotokaart</Title>
      {root_srs}
      <Layer><Name>EESTIFOTO</Name><Title>Eesti ortofoto</Title>{child_srs}</Layer>
    </Layer>
  </Capability>
</WMT_MS_Capabilities>"#
        )
    }

    #[test]
    fn a_layer_inherits_its_parents_projection() {
        let layers = parse_capabilities(&root_srs_capabilities("<SRS>EPSG:3301</SRS>", "")).expect("parse");
        assert_eq!((layers[0].name.as_str(), layers[0].crs.as_str()), ("EESTIFOTO", "EPSG:3301"));
    }

    #[test]
    fn web_mercator_wins_when_offered() {
        let xml = root_srs_capabilities("<SRS>EPSG:3301</SRS>", "<SRS>EPSG:4326 EPSG:900913</SRS>");
        assert_eq!(parse_capabilities(&xml).expect("parse")[0].crs, "EPSG:900913");
    }

    #[test]
    fn a_server_without_a_usable_projection_says_what_it_offers() {
        let err = parse_capabilities(&root_srs_capabilities("<SRS>EPSG:99999</SRS>", "")).expect_err("unusable");
        assert!(err.contains("EPSG:3857") && err.contains("EPSG:99999"), "{err}");
    }

    #[test]
    fn a_server_naming_no_projection_gets_web_mercator() {
        assert_eq!(parse_capabilities(&root_srs_capabilities("", "")).expect("parse")[0].crs, DEFAULT_CRS);
    }

    #[test]
    fn test_empty_capabilities() {
        let xml = r#"<?xml version="1.0"?><WMS_Capabilities><Capability></Capability></WMS_Capabilities>"#;
        assert!(parse_capabilities(xml).is_err());
    }

    #[test]
    fn whole_map_precedes_its_sublayers_in_service_order() {
        let xml = "<Layer><Name>topo</Name><Layer><Name>roads</Name></Layer>                   <Layer><Name>stations</Name></Layer></Layer>";
        let layers = parse_capabilities(xml).expect("three layers");
        let names: Vec<_> = layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["topo", "roads", "stations"]);
    }
}
