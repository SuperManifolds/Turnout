//! Links the Windows system libraries that maplibre-native's vendored `libuv`
//! and `icu` reference, as `bench/build.rs` does.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for lib in [
            "advapi32", "ole32", "shell32", "iphlpapi", "user32", "userenv", "ws2_32", "dbghelp",
            "psapi", "secur32", "crypt32",
        ] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}
