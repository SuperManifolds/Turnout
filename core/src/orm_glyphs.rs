//! SDF glyph range files for the ORM styles' local `glyphs` directory.
//!
//! maplibre-native loads a label's glyphs as `{fontstack}/{start}-{end}.pbf`, one file
//! per 256 code points of the Basic Multilingual Plane. In Tile mode a range file it
//! can't load fails the whole tile, so every range a label can touch needs a file,
//! even one holding no glyphs.

/// Code points per glyph range file.
const GLYPH_RANGE_SIZE: u32 = 256;
/// End (exclusive) of the code points maplibre-native requests glyph ranges for.
const GLYPH_RANGE_LIMIT: u32 = 0x1_0000;
/// Protobuf wire type of a length-delimited field.
const WIRE_LEN: u8 = 2;
/// `glyphs.stacks`, `fontstack.name` and `fontstack.range` field numbers.
const FIELD_STACKS: u8 = 1;
const FIELD_NAME: u8 = 1;
const FIELD_RANGE: u8 = 2;
/// Low seven bits of a varint byte, and its continuation bit.
const VARINT_PAYLOAD: usize = 0x7f;
const VARINT_MORE: u8 = 0x80;

/// The file stem of every glyph range maplibre-native can request, `"0-255"` through
/// `"65280-65535"`.
pub fn glyph_ranges() -> impl Iterator<Item = String> {
    (0..GLYPH_RANGE_LIMIT)
        .step_by(GLYPH_RANGE_SIZE as usize)
        .map(|start| format!("{start}-{}", start + GLYPH_RANGE_SIZE - 1))
}

/// A glyph range PBF for `fontstack` and `range` that holds no glyphs, so labels
/// skip the characters in it instead of failing the tile.
#[must_use]
pub fn empty_glyph_range_pbf(fontstack: &str, range: &str) -> Vec<u8> {
    let mut stack = Vec::new();
    put_bytes(&mut stack, FIELD_NAME, fontstack.as_bytes());
    put_bytes(&mut stack, FIELD_RANGE, range.as_bytes());
    let mut glyphs = Vec::new();
    put_bytes(&mut glyphs, FIELD_STACKS, &stack);
    glyphs
}

/// Appends a length-delimited protobuf field.
fn put_bytes(out: &mut Vec<u8>, field: u8, bytes: &[u8]) {
    out.push((field << 3) | WIRE_LEN);
    put_varint(out, bytes.len());
    out.extend_from_slice(bytes);
}

fn put_varint(out: &mut Vec<u8>, mut value: usize) {
    while value > VARINT_PAYLOAD {
        out.push((value & VARINT_PAYLOAD) as u8 | VARINT_MORE);
        value >>= 7;
    }
    out.push(value as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_cover_the_basic_multilingual_plane() {
        let ranges: Vec<String> = glyph_ranges().collect();
        assert_eq!(ranges.len(), 256);
        assert_eq!(ranges[0], "0-255");
        assert_eq!(ranges[14], "3584-3839");
        assert_eq!(ranges[255], "65280-65535");
    }

    /// `glyphs { stacks { name: "A" range: "0-255" } }` in protobuf wire format.
    #[test]
    fn empty_range_encodes_a_fontstack_without_glyphs() {
        let pbf = empty_glyph_range_pbf("A", "0-255");
        let expected = [
            0x0a, 0x0a, // stacks, 10 bytes
            0x0a, 0x01, b'A', // name
            0x12, 0x05, b'0', b'-', b'2', b'5', b'5', // range
        ];
        assert_eq!(pbf, expected);
    }

    #[test]
    fn long_fields_use_multi_byte_lengths() {
        let name = "N".repeat(200);
        let pbf = empty_glyph_range_pbf(&name, "0-255");
        // The stack is 3 + 200 + 7 = 210 bytes: varint 0xd2 0x01.
        assert_eq!(&pbf[..3], &[0x0a, 0xd2, 0x01]);
        assert_eq!(&pbf[3..6], &[0x0a, 0xc8, 0x01]);
        assert_eq!(pbf.len(), 3 + 210);
    }
}
