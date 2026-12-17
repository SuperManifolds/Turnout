use std::fmt::Write as _;
use std::path::Path;

/// The bundled SDF glyph tree, `<fontstack>/<range>.pbf`.
const GLYPHS_DIR: &str = "resources/orm/glyphs";

/// Windows system libraries that maplibre-native's vendored `libuv` and `icu`
/// reference (registry, COM, shell, IP helper, sockets). Nothing else in this
/// crate's graph links them on Windows, so they are requested here.
const WINDOWS_LINK_LIBS: &[&str] = &[
    "advapi32", "ole32", "shell32", "iphlpapi", "user32", "userenv", "ws2_32", "dbghelp", "psapi",
    "secur32", "crypt32",
];

fn main() {
    write_bundled_glyphs();
    link_windows_libs();
}

/// Links [`WINDOWS_LINK_LIBS`] when building for Windows.
fn link_windows_libs() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for lib in WINDOWS_LINK_LIBS {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}

/// Generates `$OUT_DIR/orm_glyphs.rs`: a `BUNDLED` table of `(fontstack, range, bytes)`
/// embedding every glyph range PBF under [`GLYPHS_DIR`], for `orm_glyphs.rs`.
fn write_bundled_glyphs() {
    println!("cargo:rerun-if-changed={GLYPHS_DIR}");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(GLYPHS_DIR);
    let mut entries = Vec::new();
    for stack in std::fs::read_dir(&root).expect("read the bundled glyphs dir") {
        let stack = stack.expect("glyphs dir entry");
        if !stack.file_type().expect("glyphs dir entry type").is_dir() {
            continue;
        }
        for file in std::fs::read_dir(stack.path()).expect("read a fontstack dir") {
            let path = file.expect("fontstack dir entry").path();
            let Some(range) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if path.extension().is_some_and(|e| e == "pbf") {
                entries.push((
                    stack.file_name().to_string_lossy().into_owned(),
                    range.to_owned(),
                    path.clone(),
                ));
            }
        }
    }
    entries.sort();
    let mut out =
        String::from("/// `(fontstack, range, bytes)` of every bundled glyph range PBF.\n");
    out.push_str("pub(crate) const BUNDLED: &[(&str, &str, &[u8])] = &[\n");
    for (stack, range, path) in &entries {
        writeln!(
            out,
            "    ({stack:?}, {range:?}, include_bytes!({:?})),",
            path.display().to_string()
        )
        .expect("write to a String");
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("orm_glyphs.rs");
    std::fs::write(dest, out).expect("write the bundled glyphs table");
}
