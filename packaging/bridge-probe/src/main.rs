//! Bridge-test probe. It stands in for an installed Turnout v0.8.0: the same
//! Tauri and tauri-plugin-updater versions, the release public key, and the
//! update flow v0.8.0 runs once the user accepts the prompt (check, download and
//! install, restart). The endpoint is a loopback `latest.json` serving the
//! release candidate, so the old updater installs the new artifacts before they
//! are published.
//!
//! Each step is appended to the file named by `PROBE_LOG`, since the process
//! ends inside the install on Windows and in the restart elsewhere.

use std::io::Write;

use tauri::AppHandle;
use tauri_plugin_updater::UpdaterExt;

const LOG_ENV: &str = "PROBE_LOG";
const EXIT_FAILED: i32 = 1;
const EXIT_NO_UPDATE: i32 = 2;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { update(handle).await });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("the probe failed to start");
}

async fn update(app: AppHandle) {
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(err) => return fail(&app, &format!("updater unavailable: {err}")),
    };
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => {
            log("no update offered");
            return app.exit(EXIT_NO_UPDATE);
        }
        Err(err) => return fail(&app, &format!("check failed: {err}")),
    };
    log(&format!(
        "installing {} over {}",
        update.version, update.current_version
    ));
    if let Err(err) = update.download_and_install(|_, _| {}, || {}).await {
        return fail(&app, &format!("install failed: {err}"));
    }
    log(&format!("installed {}", update.version));
    app.restart();
}

fn fail(app: &AppHandle, message: &str) {
    log(message);
    app.exit(EXIT_FAILED);
}

fn log(message: &str) {
    let line = format!("probe: {message}");
    eprintln!("{line}");
    let Some(path) = std::env::var_os(LOG_ENV) else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}
