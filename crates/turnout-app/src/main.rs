//! Turnout's desktop app. This stub holds the packaging contract (the binary
//! name, `--version` and the bundle marker) for the release pipeline.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod bundle_kind;
// Built for its tests until the app shell starts the updater.
#[cfg(test)]
mod updater;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const VERSION_FLAG: &str = "--version";
const UNKNOWN_BUNDLE: &str = "unknown";

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == VERSION_FLAG)
    {
        println!("{VERSION}");
        return;
    }
    let bundle = bundle_kind::bundle_kind().map_or(UNKNOWN_BUNDLE, bundle_kind::BundleKind::as_str);
    println!("Turnout {VERSION} ({bundle})");
}
