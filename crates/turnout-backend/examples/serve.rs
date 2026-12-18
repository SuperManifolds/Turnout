//! Starts every server headless, the way the app does before its window opens,
//! and serves until interrupted:
//!
//! ```sh
//! cargo run -p turnout-backend --example serve -- [--settings <settings.json>]
//! ```
//!
//! Without `--settings` it uses the app's own settings file. It prints each URL
//! NIMBY Rails can use, and every server that couldn't take its port.

use std::path::PathBuf;

use turnout_backend::{Backend, BackendConfig};

const SETTINGS_FLAG: &str = "--settings";
const USAGE: &str = "usage: serve [--settings <settings.json>]";

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let Some(config) = config_from_args() else {
        eprintln!("{USAGE}");
        return std::process::ExitCode::FAILURE;
    };
    let (backend, _events) = match Backend::start(&config) {
        Ok(started) => started,
        Err(e) => {
            eprintln!("could not start the backend: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    print_urls(&backend);
    loop {
        std::thread::park();
    }
}

/// The settings file from `--settings`, or the app's default.
fn config_from_args() -> Option<BackendConfig> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next(), args.next()) {
        (None, ..) => BackendConfig::from_default_path(),
        (Some(SETTINGS_FLAG), Some(path), None) => Some(BackendConfig::new(PathBuf::from(path))),
        _ => None,
    }
}

fn print_urls(backend: &Backend) {
    println!("settings: {}", backend.settings_path().display());
    match backend.orm_tilejson_url() {
        Some(url) => println!("ORM: {url}"),
        None => println!(
            "ORM: not running ({})",
            backend.orm_health().disabled_reason.unwrap_or_default()
        ),
    }
    for group in backend.overlay_status().groups {
        println!(
            "group {} '{}': {}",
            group.id, group.name, group.tilejson_url
        );
    }
    match backend.handle().block_on(backend.start_cartometro()) {
        Ok(info) => println!("CartoMetro: {}/<city>/tilejson.json", info.base_url),
        Err(e) => println!("CartoMetro: not running ({e})"),
    }
    for problem in backend.server_problems() {
        println!(
            "unavailable: {:?} on port {}: {}",
            problem.server, problem.port, problem.reason
        );
    }
}
