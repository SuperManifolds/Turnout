//! SDF glyphs for the ORM styles.
//!
//! `OpenRailwayMap` moved from serving SDF glyph PBFs to client-side TTF `font-faces`,
//! and maplibre-native needs SDF glyph PBFs, so the online and offline styles load
//! glyphs from [`GLYPHS_URL`] on orm.sorlie.io and `orm_net` answers those requests:
//!
//! - a range bundled here (Noto Sans and the Noto script fonts: Latin, Greek,
//!   Cyrillic, Armenian, Hebrew, Arabic, the Indic scripts, Thai, Khmer, Myanmar,
//!   Georgian, Ethiopic, Mongolian and more) is served from the app;
//! - any other range (CJK, Hangul) is fetched from orm.sorlie.io and kept in
//!   maplibre-native's disk cache;
//! - a fetch that fails (offline, a range no font covers) gets an empty glyph PBF,
//!   because maplibre-native fails a whole tile on a glyph range it can't load.
//!   Those characters don't draw and the rest of the tile does.
//!
//! `scripts/build_orm_glyphs.mjs` generates both the bundled tree
//! (`resources/orm/glyphs`, embedded by `build.rs`) and the orm.sorlie.io tree.

use turnout_core::orm_glyphs::empty_glyph_range_pbf;

include!(concat!(env!("OUT_DIR"), "/orm_glyphs.rs"));

/// The glyphs URL template the ORM styles load. The host stays orm.sorlie.io whatever
/// ORM base is configured, since other ORM hosts serve no glyph PBFs.
pub const GLYPHS_URL: &str = "https://orm.sorlie.io/glyphs/{fontstack}/{range}.pbf";

/// The bundled PBF for `fontstack` and `range` (e.g. `"0-255"`), if the app ships it.
#[must_use]
pub fn bundled(fontstack: &str, range: &str) -> Option<&'static [u8]> {
    BUNDLED
        .iter()
        .find(|(stack, r, _)| *stack == fontstack && *r == range)
        .map(|(_, _, bytes)| *bytes)
}

/// A glyph range PBF holding no glyphs, for a range nothing can supply.
#[must_use]
pub fn empty(fontstack: &str, range: &str) -> Vec<u8> {
    empty_glyph_range_pbf(fontstack, range)
}

/// The fontstack and range of a glyph request URL (`.../{fontstack}/{range}.pbf`),
/// with the fontstack percent-decoded.
#[must_use]
pub fn parse_glyph_url(url: &str) -> Option<(String, String)> {
    let path = url.split(['?', '#']).next()?;
    let mut segments = path.rsplit('/');
    let range = segments.next()?.strip_suffix(".pbf")?;
    let stack = percent_decode(segments.next()?)?;
    (!stack.is_empty() && !range.is_empty()).then(|| (stack, range.to_owned()))
}

/// Decodes `%XX` escapes; `None` for a malformed escape or invalid UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fontstack_and_range_from_a_glyph_url() {
        assert_eq!(
            parse_glyph_url("https://orm.sorlie.io/glyphs/OpenRailwayMap-Bold/3584-3839.pbf"),
            Some(("OpenRailwayMap-Bold".to_owned(), "3584-3839".to_owned()))
        );
        assert_eq!(
            parse_glyph_url("https://example.org/font/Noto%20Sans%20Bold,Fallback/0-255.pbf?v=2"),
            Some(("Noto Sans Bold,Fallback".to_owned(), "0-255".to_owned()))
        );
        assert_eq!(
            parse_glyph_url("https://orm.sorlie.io/sprite/symbols.json"),
            None
        );
        assert_eq!(
            parse_glyph_url("https://orm.sorlie.io/glyphs/Bad%2/0-255.pbf"),
            None
        );
    }

    /// The scripts the first reports and the city survey (`orm-bench glyphs`) found
    /// in rail labels ship with the app for both label fontstacks: Thai (Bangkok),
    /// Arabic (Cairo), Devanagari/Bengali, Tamil, Myanmar, Khmer, Mongolian, Hebrew.
    #[test]
    fn label_fontstacks_bundle_the_surveyed_scripts() {
        let ranges = [
            "0-255",
            "1280-1535",
            "1536-1791",
            "2304-2559",
            "2816-3071",
            "3584-3839",
            "4096-4351",
            "5888-6143",
            "6144-6399",
        ];
        for stack in ["OpenRailwayMap-Regular", "OpenRailwayMap-Bold"] {
            for range in ranges {
                assert!(
                    bundled(stack, range).is_some(),
                    "{stack} {range} is bundled"
                );
            }
        }
    }

    /// CJK stays on orm.sorlie.io: ~32 MB per fontstack would double the app.
    #[test]
    fn cjk_is_not_bundled() {
        assert!(bundled("OpenRailwayMap-Bold", "19968-20223").is_none());
        assert!(bundled("OpenRailwayMap-Bold", "44032-44287").is_none());
    }

    /// Every fontstack a style uses has bundled Latin glyphs.
    /// The fontstacks a `format` expression's sections override, anywhere in `value`.
    fn format_section_fonts(value: &serde_json::Value, fonts: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(options) => {
                if let Some(stack) = options.get("text-font") {
                    let stack = stack.get(1).unwrap_or(stack);
                    let names = stack.as_array().expect("format text-font is a literal list");
                    fonts.extend(names.iter().map(|f| f.as_str().expect("font name").to_owned()));
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    format_section_fonts(item, fonts);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn every_style_font_has_bundled_glyphs() {
        for (name, json) in crate::orm_tiles::STYLES {
            let style: serde_json::Value =
                serde_json::from_str(json).expect("embedded style parses");
            // A font-faces entry's relative URL reaches no file source, and a label
            // that resolves through it never finishes loading.
            assert!(style.get("font-faces").is_none(), "{name} keeps a font-faces table");
            for layer in style["layers"].as_array().expect("layers") {
                let mut fonts: Vec<String> = layer["layout"]["text-font"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|font| font.as_str().expect("text-font is a literal list").to_owned())
                    .collect();
                format_section_fonts(&layer["layout"]["text-field"], &mut fonts);
                for font in fonts {
                    assert!(
                        bundled(&font, "0-255").is_some(),
                        "{name} layer {} uses unbundled font {font}",
                        layer["id"]
                    );
                }
            }
        }
    }
}
