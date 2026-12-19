use serde::Deserialize;
use serde::de::{SeqAccess, Visitor};
use serde_json::Value;

use crate::error::CoreError;

use crate::kml::{Geometry, OverlayData, Placemark, Style};
use crate::overlay_style::{self, DefaultColors};

const COLORS: DefaultColors = DefaultColors {
    line: [51, 136, 255, 200],
    fill: [51, 136, 255, 80],
    point: [255, 85, 0, 220],
    line_width: 2.0,
    polygon_outline_width: 1.0,
};

#[derive(Deserialize)]
struct Document {
    features: Option<Features>,
    // Single features and bare geometries use the same parser as collection entries.
    #[serde(flatten)]
    root: serde_json::Map<String, Value>,
}

struct Features(OverlayData);

impl<'de> Deserialize<'de> for Features {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Collection;

        impl<'de> Visitor<'de> for Collection {
            type Value = Features;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a GeoJSON features array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Features, A::Error> {
                let mut data = OverlayData::default();
                // Drop each feature's JSON tree and unused properties before reading the next.
                while let Some(feature) = seq.next_element::<Value>()? {
                    add_feature(&mut data, &feature);
                }
                Ok(Features(data))
            }
        }

        deserializer.deserialize_seq(Collection)
    }
}

pub fn parse_geojson(json: &str) -> Result<OverlayData, CoreError> {
    let doc: Document = serde_json::from_str(json).map_err(|e| CoreError::Parse {
        format: "geojson",
        detail: e.to_string(),
    })?;
    let root = Value::Object(doc.root);
    let name = root["name"].as_str().map(String::from);
    let mut data = match root["type"].as_str() {
        Some("FeatureCollection") => {
            doc.features
                .ok_or_else(|| CoreError::Parse {
                    format: "geojson",
                    detail: "FeatureCollection has no features array".into(),
                })?
                .0
        }
        Some("Feature") => {
            let mut data = OverlayData::default();
            add_feature(&mut data, &root);
            data
        }
        Some(
            "Point" | "MultiPoint" | "LineString" | "MultiLineString" | "Polygon" | "MultiPolygon"
            | "GeometryCollection",
        ) => {
            let mut data = OverlayData::default();
            let mut feature = Value::Null;
            feature["geometry"] = root;
            add_feature(&mut data, &feature);
            data
        }
        _ => {
            return Err(CoreError::Parse {
                format: "geojson",
                detail: "not a valid GeoJSON document".into(),
            });
        }
    };
    data.name = name;
    Ok(data)
}

fn add_feature(data: &mut OverlayData, feature: &Value) {
    let i = data.placemarks.len();
    let geometry = parse_geometry(feature.get("geometry").unwrap_or(&serde_json::Value::Null));
    let Some(geometry) = geometry else { return };

    let props = feature
        .get("properties")
        .unwrap_or(&serde_json::Value::Null);
    let name = props["name"]
        .as_str()
        .or_else(|| props["NAME"].as_str())
        .or_else(|| props["title"].as_str())
        .map(String::from);

    let style = extract_style(feature);
    let style_id = if style.line_color.is_some() || style.fill_color.is_some() {
        let id = format!("_geojson_{i}");
        data.styles.insert(id.clone(), style);
        id
    } else {
        let default_id = overlay_style::default_style_id("_geojson", &geometry);
        if !data.styles.contains_key(&default_id) {
            data.styles.insert(
                default_id.clone(),
                overlay_style::default_style_for(&geometry, &COLORS),
            );
        }
        default_id
    };

    data.placemarks.push(Placemark {
        name,
        style_url: Some(format!("#{style_id}")),
        geometry,
    });
}

const MAX_GEOMETRY_DEPTH: usize = 10;

fn parse_geometry(val: &serde_json::Value) -> Option<Geometry> {
    parse_geometry_depth(val, 0)
}

fn parse_geometry_depth(val: &serde_json::Value, depth: usize) -> Option<Geometry> {
    if depth > MAX_GEOMETRY_DEPTH { return None; }
    let geom_type = val["type"].as_str()?;
    match geom_type {
        "Point" => {
            let coords = val["coordinates"].as_array()?;
            let lon = coords.first()?.as_f64()?;
            let lat = coords.get(1)?.as_f64()?;
            Some(Geometry::Point { lon, lat })
        }
        "MultiPoint" => {
            let coords = val["coordinates"].as_array()?;
            let points: Vec<Geometry> = coords.iter().filter_map(|c| {
                let arr = c.as_array()?;
                Some(Geometry::Point { lon: arr.first()?.as_f64()?, lat: arr.get(1)?.as_f64()? })
            }).collect();
            if points.is_empty() { None } else { Some(Geometry::Multi(points)) }
        }
        "LineString" => {
            let coords = parse_coord_array(&val["coordinates"])?;
            if coords.len() < 2 { return None; }
            Some(Geometry::LineString { coords })
        }
        "MultiLineString" => {
            let lines: Vec<Geometry> = val["coordinates"].as_array()?
                .iter()
                .filter_map(|ring| {
                    let coords = parse_coord_array(ring)?;
                    if coords.len() < 2 { return None; }
                    Some(Geometry::LineString { coords })
                })
                .collect();
            match lines.len() {
                0 => None,
                1 => Some(lines.into_iter().next().expect("checked")),
                _ => Some(Geometry::Multi(lines)),
            }
        }
        "Polygon" => {
            let rings = val["coordinates"].as_array()?;
            let outer = parse_coord_array(rings.first()?)?;
            if outer.len() < 3 { return None; }
            let inner: Vec<Vec<(f64, f64)>> = rings.iter().skip(1)
                .filter_map(|r| {
                    let coords = parse_coord_array(r)?;
                    if coords.len() < 3 { return None; }
                    Some(coords)
                })
                .collect();
            Some(Geometry::Polygon { outer, inner })
        }
        "MultiPolygon" => {
            let polygons: Vec<Geometry> = val["coordinates"].as_array()?
                .iter()
                .filter_map(|poly| {
                    let rings = poly.as_array()?;
                    let outer = parse_coord_array(rings.first()?)?;
                    if outer.len() < 3 { return None; }
                    let inner: Vec<Vec<(f64, f64)>> = rings.iter().skip(1)
                        .filter_map(parse_coord_array)
                        .filter(|c| c.len() >= 3)
                        .collect();
                    Some(Geometry::Polygon { outer, inner })
                })
                .collect();
            match polygons.len() {
                0 => None,
                1 => Some(polygons.into_iter().next().expect("checked")),
                _ => Some(Geometry::Multi(polygons)),
            }
        }
        "GeometryCollection" => {
            let geoms: Vec<Geometry> = val["geometries"].as_array()?
                .iter()
                .filter_map(|g| parse_geometry_depth(g, depth + 1))
                .collect();
            if geoms.is_empty() { None } else { Some(Geometry::Multi(geoms)) }
        }
        _ => None,
    }
}

fn parse_coord_array(val: &serde_json::Value) -> Option<Vec<(f64, f64)>> {
    let arr = val.as_array()?;
    let mut coords = Vec::with_capacity(arr.len());
    coords.extend(arr.iter().filter_map(|c| {
        let pair = c.as_array()?;
        Some((pair.first()?.as_f64()?, pair.get(1)?.as_f64()?))
    }));
    if coords.is_empty() {
        None
    } else {
        Some(coords)
    }
}

fn extract_style(feature: &serde_json::Value) -> Style {
    let props = &feature["properties"];
    let mut style = Style::default();

    if let Some(color) = props["stroke"].as_str().and_then(overlay_style::parse_css_color) {
        style.line_color = Some(color);
    }
    if let Some(color) = props["marker-color"].as_str().and_then(overlay_style::parse_css_color) {
        style.line_color = Some(color);
    }
    if let Some(w) = props["stroke-width"].as_f64() {
        style.line_width = Some(w as f32);
    }
    if let Some(opacity) = props["stroke-opacity"].as_f64()
        && let Some(ref mut c) = style.line_color
    {
        c[3] = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
    }
    if let Some(color) = props["fill"].as_str().and_then(overlay_style::parse_css_color) {
        style.fill_color = Some(color);
        style.poly_fill = Some(true);
    }
    if let Some(opacity) = props["fill-opacity"].as_f64()
        && let Some(ref mut c) = style.fill_color
    {
        c[3] = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
    }

    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_feature_collection() {
        let json = r##"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": { "name": "A line", "stroke": "#ff0000", "stroke-width": 3 },
                    "geometry": { "type": "LineString", "coordinates": [[0,0],[1,1],[2,0]] }
                },
                {
                    "type": "Feature",
                    "properties": { "fill": "#00ff00", "fill-opacity": 0.5 },
                    "geometry": { "type": "Polygon", "coordinates": [[[0,0],[1,0],[1,1],[0,1],[0,0]]] }
                }
            ]
        }"##;
        let data = parse_geojson(json).expect("parse");
        assert_eq!(data.placemarks.len(), 2);
        assert_eq!(data.placemarks[0].name.as_deref(), Some("A line"));

        let style = data.resolve_style(&data.placemarks[0]);
        assert_eq!(style.line_color, Some([255, 0, 0, 255]));
        assert_eq!(style.line_width, Some(3.0));

        let fill_style = data.resolve_style(&data.placemarks[1]);
        assert_eq!(fill_style.fill_color, Some([0, 255, 0, 127]));
    }

    #[test]
    fn test_single_geometry() {
        let json = r#"{ "type": "Point", "coordinates": [10.5, 48.2] }"#;
        let data = parse_geojson(json).expect("parse");
        assert_eq!(data.placemarks.len(), 1);
        match &data.placemarks[0].geometry {
            Geometry::Point { lon, lat } => {
                assert!((lon - 10.5).abs() < 1e-10);
                assert!((lat - 48.2).abs() < 1e-10);
            }
            _ => panic!("expected Point"),
        }
    }

    #[test]
    fn test_multi_polygon() {
        let json = r#"{
            "type": "Feature",
            "properties": {},
            "geometry": {
                "type": "MultiPolygon",
                "coordinates": [
                    [[[0,0],[1,0],[1,1],[0,0]]],
                    [[[2,2],[3,2],[3,3],[2,2]]]
                ]
            }
        }"#;
        let data = parse_geojson(json).expect("parse");
        assert_eq!(data.placemarks.len(), 1);
        match &data.placemarks[0].geometry {
            Geometry::Multi(gs) => assert_eq!(gs.len(), 2),
            _ => panic!("expected Multi"),
        }
    }

    #[test]
    fn test_geometry_collection() {
        let json = r#"{
            "type": "Feature",
            "properties": {},
            "geometry": {
                "type": "GeometryCollection",
                "geometries": [
                    { "type": "Point", "coordinates": [1, 2] },
                    { "type": "LineString", "coordinates": [[0,0],[1,1]] }
                ]
            }
        }"#;
        let data = parse_geojson(json).expect("parse");
        assert_eq!(data.placemarks.len(), 1);
        match &data.placemarks[0].geometry {
            Geometry::Multi(gs) => assert_eq!(gs.len(), 2),
            _ => panic!("expected Multi"),
        }
    }

    #[test]
    fn test_multi_linestring() {
        let json = r#"{
            "type": "Feature",
            "properties": {},
            "geometry": {
                "type": "MultiLineString",
                "coordinates": [[[0,0],[1,1]], [[2,2],[3,3],[4,4]]]
            }
        }"#;
        let data = parse_geojson(json).expect("parse");
        match &data.placemarks[0].geometry {
            Geometry::Multi(gs) => {
                assert_eq!(gs.len(), 2);
                match &gs[1] {
                    Geometry::LineString { coords } => assert_eq!(coords.len(), 3),
                    _ => panic!("expected LineString"),
                }
            }
            _ => panic!("expected Multi"),
        }
    }

    #[test]
    fn test_malformed_geojson() {
        assert!(parse_geojson("not json").is_err());
        assert!(parse_geojson(r#"{"type":"Unknown"}"#).is_err());
        assert!(parse_geojson(r#"{"type":"FeatureCollection"}"#).is_err());
    }

    #[test]
    fn test_nested_geometry_collection_depth_limit() {
        let mut json = r#"{"type":"GeometryCollection","geometries":["#.to_string();
        for _ in 0..20 {
            json.push_str(r#"{"type":"GeometryCollection","geometries":["#);
        }
        json.push_str(r#"{"type":"Point","coordinates":[0,0]}"#);
        for _ in 0..20 {
            json.push_str("]}");
        }
        json.push_str("]}");
        let data = parse_geojson(&json).expect("parse without stack overflow");
        assert_eq!(data.placemarks.len(), 0);
    }

    #[test]
    fn survey_lines_keep_only_their_coordinate_storage() {
        let coords = [[10.74, 59.91]; 20];
        let feature = serde_json::json!({"type":"Feature", "geometry":{"type":"LineString", "coordinates":coords}});
        let input = serde_json::json!({"type":"FeatureCollection", "features":vec![feature; 100]});
        let data = parse_geojson(&input.to_string()).expect("survey");
        assert_eq!(data.placemarks.len(), 100);
        assert_eq!(data.styles.len(), 1);
        for pm in data.placemarks {
            let Geometry::LineString { coords } = pm.geometry else {
                panic!("line")
            };
            assert_eq!(coords.len(), 20);
            assert_eq!(coords.capacity(), coords.len());
        }
    }
}
