//! Automatic crash reporting via Sentry.
//!
//! Captures four classes of failure and uploads them:
//! - **Native crashes** (segfaults, aborts — e.g. an FFI blow-up in the ORM
//!   renderer during startup) via Sentry's minidump integration, which re-execs
//!   this binary as a separate crash-reporter process so it outlives the crash.
//! - **Rust panics**, via Sentry's default panic integration.
//! - **Frontend/webview errors**, from the `@sentry/browser` bundle that
//!   `tauri-plugin-sentry` injects into every webview (see [`main`]).
//! - **`WebView2` process crashes** (Windows), uploaded on the next launch from
//!   the minidumps the `WebView2` runtime writes (see `webview_dumps`).
//!
//! The DSN is baked at build time from `TURNOUT_SENTRY_DSN`. Without it — every
//! local dev build — reporting is a no-op. Users can opt out in Settings; that
//! flag is read straight from the on-disk settings store here, before Tauri (and
//! its store plugin) starts, so nothing is sent when the user has disabled it.

/// Sentry ingest endpoint, baked at build time. `None` (or empty) in builds
/// without `TURNOUT_SENTRY_DSN` set — all local dev builds — disabling reporting.
const DSN: Option<&str> = option_env!("TURNOUT_SENTRY_DSN");

/// Settings key gating crash reporting. Absent or `true` means enabled: this is
/// opt-out, so a first-launch crash still reports before the user sees the toggle.
const CRASH_REPORTING_KEY: &str = "crash_reporting";

/// Settings key holding the preferred GPU adapter, attached to events as a tag.
const GPU_ADAPTER_KEY: &str = "gpu_adapter";

/// Settings key holding the app version last seen on disk. Compared against the
/// running version at startup to tell a fresh install from an in-place update.
const LAST_VERSION_KEY: &str = "last_seen_version";

/// Settings key holding how many times the app has launched (with reporting on).
const RUN_COUNT_KEY: &str = "run_count";

/// Settings key holding the last startup condition sent to Sentry, as
/// `<version>|<condition>` (see [`first_report_of`]).
const REPORTED_CONDITION_KEY: &str = "reported_startup_condition";

/// The running app version (`tauri.conf.json` is kept in sync with this at
/// release time). `sentry::release_name!` also carries it, but the tags below let
/// a report be sliced by *transition* — did this crash only start after an update.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The GPU backend mbgl (the ORM renderer) is compiled against — Metal on macOS,
/// Vulkan elsewhere, matching `maplibre_native`'s default features. Update this if
/// the crate's backend feature changes.
#[cfg(target_os = "macos")]
const RENDER_BACKEND: &str = "metal";
#[cfg(not(target_os = "macos"))]
const RENDER_BACKEND: &str = "vulkan";

/// Tags and the GPU context every event carries, native minidumps included. It is
/// collected before `sentry::init`, because the crash reporter process starts
/// inside `init` and never returns from it: the reporter applies its own copy to
/// each minidump event, and the app process applies it to its scope after `init`.
#[derive(Default)]
struct ScopeData {
    tags: Vec<(&'static str, String)>,
    gpu: Option<sentry::protocol::GpuContext>,
}

impl ScopeData {
    fn tag<V: ToString + ?Sized>(&mut self, key: &'static str, value: &V) {
        self.tags.push((key, value.to_string()));
    }

    fn apply(&self, scope: &mut sentry::Scope) {
        for (key, value) in &self.tags {
            scope.set_tag(key, value);
        }
        if let Some(gpu) = &self.gpu {
            scope.set_context("gpu", gpu.clone());
        }
    }
}

/// Attach system resources to the Sentry scope: RAM, CPU, and free disk space.
/// Low disk (a near-full drive) and low RAM cause a wide range of otherwise
/// baffling failures — including graphics/driver init — so this helps far beyond
/// the GPU case.
fn attach_system_scope(data: &mut ScopeData) {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();

    let bytes_to_mb = |b: u64| b / (1024 * 1024);
    let cpu = sys.cpus().first().map(|c| c.brand().trim().to_string()).filter(|s| !s.is_empty());

    // Free space on the drive holding our tile cache (writing there fails when
    // it's full) and the smallest free across all drives (a near-full system).
    let cache_dir = dirs_next::cache_dir();
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let (mut min_free, mut cache_free, mut best_prefix) = (None::<u64>, None::<u64>, 0usize);
    for disk in disks.list() {
        let free = disk.available_space();
        min_free = Some(min_free.map_or(free, |m: u64| m.min(free)));
        let mount = disk.mount_point();
        if let Some(dir) = &cache_dir
            && dir.starts_with(mount)
            && mount.as_os_str().len() >= best_prefix
        {
            best_prefix = mount.as_os_str().len();
            cache_free = Some(free);
        }
    }

    data.tag("ram_total_mb", &bytes_to_mb(sys.total_memory()));
    data.tag("ram_available_mb", &bytes_to_mb(sys.available_memory()));
    data.tag("cpu_logical", &sys.cpus().len());
    if let Some(cpu) = &cpu {
        data.tag("cpu", cpu.as_str());
    }
    if let Some(physical) = sysinfo::System::physical_core_count() {
        data.tag("cpu_physical", &physical);
    }
    if let Some(free) = cache_free {
        data.tag("disk_free_mb", &bytes_to_mb(free));
    }
    if let Some(free) = min_free {
        data.tag("disk_min_free_mb", &bytes_to_mb(free));
    }
}

/// Attach the machine's GPU details and the render backend to the Sentry scope, so
/// every event — including native minidumps — records what hardware is present and
/// which backend mbgl is trying to use. No adapter (`gpu = "none"`) is itself the
/// signal for the Vulkan-init crash.
fn attach_gpu_scope(store: Option<&serde_json::Value>, data: &mut ScopeData) {
    let gpus = crate::gpu::list_gpus();
    let primary = gpus.first();

    // The adapter the user pinned in Settings, and (resolved from the live list)
    // the backend it renders through.
    let selected = store
        .and_then(|s| s.get(GPU_ADAPTER_KEY))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty());
    let selected_backend = selected
        .and_then(|name| gpus.iter().find(|g| g.name == name))
        .map(|g| g.backend.clone());

    // Whether the backend mbgl actually renders with is usable. This is the
    // decisive tag: a machine can list a GPU via DX12 (in `gpu` below) while its
    // Vulkan runtime is missing/broken — the exact case that crashes mbgl. macOS
    // (Metal) is always ok.
    let render_ok = if RENDER_BACKEND == "metal" {
        gpus.iter().any(|g| g.backend == "Metal")
    } else {
        gpus.iter().any(|g| g.backend == "Vulkan")
    };

    // The precise state of the Vulkan loader mbgl loads (missing / broken / ok)
    // and the path that resolves — distinguishes a shadowing `vulkan-1.dll`.
    let loader = crate::vulkan::probe_loader();

    // Registered Vulkan drivers (ICDs) and implicit layers: no ICD explains "no
    // Vulkan" on capable hardware; a stale/broken implicit layer explains a crash.
    let (icds, layers) = crate::vulkan::registry_summary();

    // Every adapter, so a hybrid (e.g. NVIDIA dGPU + AMD iGPU) laptop is visible.
    let all_gpus = gpus
        .iter()
        .map(|g| format!("{} [{}/{}]", g.name, g.backend, g.kind))
        .collect::<Vec<_>>()
        .join(" | ");

    // A remote-desktop session has no real display adapter (a common no-Vulkan
    // cause). Windows sets SESSIONNAME to `RDP-Tcp#N` under RDP, `Console` locally.
    let remote_session = std::env::var("SESSIONNAME").is_ok_and(|s| s.starts_with("RDP-"));

    data.tag("render_backend", RENDER_BACKEND);
    data.tag("render_backend_ok", if render_ok { "yes" } else { "no" });
    data.tag("vulkan_loader", &loader.tag());
    if let Some(path) = &loader.path {
        data.tag("vulkan_loader_path", path.as_str());
    }
    data.tag("vulkan_icds", &if icds.is_empty() { "none".to_string() } else { icds.join(",") });
    if !layers.is_empty() {
        data.tag("vulkan_layers", &layers.join(","));
    }
    data.tag("remote_session", if remote_session { "yes" } else { "no" });
    if !all_gpus.is_empty() {
        data.tag("gpus", all_gpus.as_str());
    }
    data.tag("gpu", primary.map_or("none", |g| g.name.as_str()));
    data.tag("gpu_backend", primary.map_or("none", |g| g.backend.as_str()));
    data.tag("gpu_type", primary.map_or("none", |g| g.kind.as_str()));
    data.tag("gpu_count", &gpus.len());
    if let Some(name) = selected {
        data.tag("gpu_adapter", name);
    }
    if let Some(backend) = &selected_backend {
        data.tag("gpu_selected_backend", backend.as_str());
    }
    // The adapter mbgl actually renders with: the pinned one, else the
    // best-ranked (first). Whether it is a software rasterizer (lavapipe /
    // WARP) is the decisive signal for "ORM is slow" reports, since a software
    // fallback pegs the CPU and renders tiles at seconds each.
    let render_device = selected
        .and_then(|name| gpus.iter().find(|g| g.name == name))
        .or(primary);
    if let Some(g) = render_device {
        data.tag("render_device", g.name.as_str());
        data.tag("render_device_software", if g.is_software { "yes" } else { "no" });
        crate::telemetry::set_render_device(&g.name);
    }
    data.gpu = primary.map(|g| sentry::protocol::GpuContext {
        name: g.name.clone(),
        api_type: Some(g.backend.clone()),
        vendor_name: g.vendor.clone(),
        driver_version: g.driver.clone(),
        ..Default::default()
    });
}

/// Process start, stamped by the first [`uptime`] call. Lets every event carry an
/// `uptime_s` tag, which separates startup crashes (init,
/// GPU, config) from steady-state ones (leaks, the tile pipeline).
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Tag events with the install/update transition, derived from the version last
/// seen on disk versus the running one. Read-only: it runs in both the app and
/// the re-exec'd reporter, so native crashes carry it too; the new version is
/// written once, later, by [`record_launch`] in the app process.
///
/// `install_kind` is `fresh` (no prior version — first launch), `updated` (a
/// different prior version — the prime "did the release do it?" signal, paired
/// with `updated_from`), or `same`. `run_count` includes the current launch.
fn attach_release_scope(store: Option<&serde_json::Value>, data: &mut ScopeData) {
    let last = store
        .and_then(|s| s.get(LAST_VERSION_KEY))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty());
    let run_count = store
        .and_then(|s| s.get(RUN_COUNT_KEY))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let install_kind = match last {
        None => "fresh",
        Some(v) if v == APP_VERSION => "same",
        Some(_) => "updated",
    };

    data.tag("install_kind", install_kind);
    data.tag("run_count", &(run_count + 1));
    if install_kind == "updated"
        && let Some(prev) = last
    {
        data.tag("updated_from", prev);
    }
}

/// Add a scope event processor that stamps every outgoing event with seconds
/// since process start. Covers Rust panics and `error!` events (native minidumps
/// are uploaded by the reporter process and carry their own timestamps instead).
fn attach_uptime_processor() {
    sentry::configure_scope(|scope| {
        scope.add_event_processor(|mut event| {
            event.tags.insert("uptime_s".to_string(), uptime().as_secs().to_string());
            Some(event)
        });
    });
}

/// Time since process start. The first call stamps the start, so `main` calls it
/// first thing.
pub(crate) fn uptime() -> std::time::Duration {
    START.get_or_init(std::time::Instant::now).elapsed()
}

/// Persist the running version and bump the launch counter, so the next startup
/// can detect an update and report the run count. Uses the Tauri store plugin, so
/// it must run in the app process **after** that plugin is initialised (the setup
/// hook), not in [`init`] which predates Tauri. Best-effort: a store failure just
/// means the next launch sees a slightly stale fingerprint.
pub fn record_launch(app: &tauri::AppHandle) {
    use tauri_plugin_store::StoreExt;
    let Ok(store) = app.store(crate::settings::SETTINGS_STORE) else {
        return;
    };
    let prev = store.get(RUN_COUNT_KEY).and_then(|v| v.as_u64()).unwrap_or(0);
    store.set(RUN_COUNT_KEY, serde_json::json!(prev + 1));
    store.set(LAST_VERSION_KEY, serde_json::json!(APP_VERSION));
    let _ = store.save();
}

/// Whether `condition`, a machine state that persists across launches (no usable
/// GPU, say), is new for this install and release, recording it when it is. The
/// next launch in the same state gets `false`, so it logs a warning instead of
/// sending the same Sentry event on every start. A changed condition or a new
/// release reports again. A store that can't be opened counts as new.
pub fn first_report_of(app: &tauri::AppHandle, condition: &str) -> bool {
    use tauri_plugin_store::StoreExt;
    let Ok(store) = app.store(crate::settings::SETTINGS_STORE) else {
        return true;
    };
    if already_reported(store.get(REPORTED_CONDITION_KEY).as_ref(), condition) {
        return false;
    }
    store.set(REPORTED_CONDITION_KEY, serde_json::json!(condition_marker(condition)));
    let _ = store.save();
    true
}

/// Whether the stored marker says this release already reported `condition`.
fn already_reported(stored: Option<&serde_json::Value>, condition: &str) -> bool {
    stored.and_then(serde_json::Value::as_str) == Some(condition_marker(condition).as_str())
}

/// The stored form of a reported startup condition: release plus condition text.
fn condition_marker(condition: &str) -> String {
    format!("{APP_VERSION}|{condition}")
}

/// Whether the store permits crash reporting. Absent key, absent store, a
/// non-bool value, or `true` all mean enabled (opt-out, fail-open) so a
/// first-launch or corrupt-store crash still reports.
fn reporting_enabled(store: Option<&serde_json::Value>) -> bool {
    store
        .and_then(|s| s.get(CRASH_REPORTING_KEY))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

/// A running Sentry client and the Tauri plugin that forwards webview events to it.
pub struct Reporting {
    /// Must be kept alive for the whole program: dropping it flushes and shuts
    /// down the transport.
    pub guard: sentry::ClientInitGuard,
    /// The Tauri half of the `tauri-plugin-sentry` integration the client holds.
    pub plugin: tauri_plugin_sentry::Sentry,
}

/// Initialise the Sentry client, or return `None` when reporting is disabled (no
/// DSN baked, an unparseable DSN, or the user opted out).
///
/// Runs in **both** the app and the re-exec'd crash-reporter process. In the
/// reporter, `sentry::init` runs the minidump server and never returns, so
/// everything a minidump event needs is collected before it.
pub fn init() -> Option<Reporting> {
    let dsn = DSN.filter(|dsn| !dsn.trim().is_empty())?;
    let store = crate::settings::read_store_from_disk();
    if !reporting_enabled(store.as_ref()) {
        return None;
    }
    // Check the DSN ourselves: `ClientOptions::dsn` panics on a malformed one,
    // which would be a worse startup crash than the ones we're trying to capture.
    let dsn = dsn.trim();
    if let Err(err) = dsn.parse::<sentry::types::Dsn>() {
        tracing::warn!("invalid Sentry DSN; crash reporting disabled: {err}");
        return None;
    }

    // GPU details let render/startup crashes be sliced by hardware, the prime
    // suspect (the mbgl Vulkan-init crash happens precisely when no adapter is
    // found). Device/OS come free via `contexts`.
    let mut data = ScopeData::default();
    attach_gpu_scope(store.as_ref(), &mut data);
    attach_system_scope(&mut data);
    attach_release_scope(store.as_ref(), &mut data);
    let data = std::sync::Arc::new(data);

    let minidump = minidump_integration(std::sync::Arc::clone(&data));
    if !minidump.is_crash_reporter_process() {
        sweep_stale_reporter_sockets();
    }
    let plugin = tauri_plugin_sentry::Sentry::new();
    let options = sentry::ClientOptions::new()
        .dsn(dsn)
        .maybe_release(sentry::release_name!())
        // Release health: one session per app run, so the dashboard reports
        // crash-free-session/user rates and per-release adoption.
        .auto_session_tracking(true)
        .session_mode(sentry::SessionMode::Application)
        // Attach a stack trace to messages/logs, not just captured errors.
        .attach_stacktrace(true)
        // Crash diagnostics only — no IP addresses or request headers.
        .send_default_pii(false)
        .traces_sampler(crate::telemetry::traces_sampler)
        .before_send_log(|mut log| {
            scrub_log(&mut log);
            Some(log)
        })
        .add_integration(plugin.clone())
        .add_integration(minidump);
    // Set by the release/nightly workflows ("production"/"nightly") so nightly
    // crashes don't pollute shipped-version stats.
    let options = match option_env!("TURNOUT_SENTRY_ENVIRONMENT") {
        Some(environment) => options.environment(environment),
        None => options,
    };
    let guard = sentry::init(options);
    // Only the app process gets here.
    sentry::configure_scope(|scope| data.apply(scope));
    attach_uptime_processor();
    attach_log_tail_to_panics();
    crate::log_tail::spawn_writer();
    Some(Reporting { guard, plugin })
}

/// The native crash reporter. On a crash it attaches the scope collected before
/// `init` and the log tail the app process last wrote to disk.
fn minidump_integration(data: std::sync::Arc<ScopeData>) -> sentry::integrations::minidump::MinidumpIntegration {
    sentry::integrations::minidump::MinidumpIntegration::new().before_capture(move |scope, _path| {
        data.apply(scope);
        if let Some(tail) = crate::log_tail::file_attachment() {
            scope.add_attachment(tail);
        }
    })
}

/// Wraps the Sentry panic hook so a panic event carries the log tail.
fn attach_log_tail_to_panics() {
    let sentry_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        sentry::with_scope(|scope| scope.add_attachment(crate::log_tail::attachment()), || sentry_hook(info));
    }));
}

/// Scrubs tile x/y and URL credentials from a structured log, as the log tail does.
fn scrub_log(log: &mut sentry::protocol::Log) {
    log.body = crate::log_tail::scrub(&log.body);
    for attribute in log.attributes.values_mut() {
        if let sentry::protocol::Value::String(text) = &mut attribute.0 {
            *text = crate::log_tail::scrub(text);
        }
    }
}

/// Only leftover reporter socket files older than this are swept, so a live
/// reporter's freshly created socket is never removed.
const REPORTER_SOCKET_MAX_AGE: std::time::Duration = std::time::Duration::from_hours(1);

/// Name of a leftover reporter IPC socket file (minidumper's `temp-socket-<uuid>`).
fn is_reporter_socket_name(name: &str) -> bool {
    name.starts_with("temp-socket-")
}

/// Remove leftover crash-reporter IPC socket files from the temp dir. On
/// Windows/macOS minidumper binds an `AF_UNIX` socket at `<temp>/temp-socket-<uuid>`
/// and never deletes it, so they accumulate; a leftover file also makes a
/// reporter's `bind` fail with `EADDRINUSE`. Only files older than
/// [`REPORTER_SOCKET_MAX_AGE`] are removed, so a live reporter's socket is left
/// alone. Best-effort — errors are ignored. (Linux uses abstract sockets, so its
/// temp dir has none of these and this is a no-op there.)
fn sweep_stale_reporter_sockets() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_reporter_socket_name) {
            continue;
        }
        let too_old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > REPORTER_SOCKET_MAX_AGE);
        if too_old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{already_reported, condition_marker, is_reporter_socket_name, reporting_enabled, APP_VERSION};
    use serde_json::json;

    #[test]
    fn reporter_socket_names_are_recognized() {
        assert!(is_reporter_socket_name(
            "temp-socket-2f1a9c0b4d5e4f6a8b7c1d2e3f405162"
        ));
        // Don't sweep unrelated temp files.
        assert!(!is_reporter_socket_name("orm-bench-cache.db"));
        assert!(!is_reporter_socket_name("settings.json"));
        assert!(!is_reporter_socket_name(""));
    }

    #[test]
    fn a_startup_condition_reports_once_per_release() {
        const NO_GPU: &str = "no working Vulkan GPU found";
        assert!(!already_reported(None, NO_GPU), "first launch reports");
        let stored = json!(condition_marker(NO_GPU));
        assert_eq!(stored, json!(format!("{APP_VERSION}|{NO_GPU}")));
        assert!(already_reported(Some(&stored), NO_GPU), "same state, same release");
        assert!(!already_reported(Some(&stored), "Vulkan loader missing"), "a new condition reports");
        let older = json!(format!("0.0.0|{NO_GPU}"));
        assert!(!already_reported(Some(&older), NO_GPU), "a new release reports");
        assert!(!already_reported(Some(&json!(7)), NO_GPU), "a malformed marker reports");
    }

    #[test]
    fn opt_out_is_honored() {
        let store = json!({ "crash_reporting": false });
        assert!(!reporting_enabled(Some(&store)));
    }

    #[test]
    fn enabled_by_default() {
        // Absent store (fresh install), absent key, and explicit true all enable.
        assert!(reporting_enabled(None));
        assert!(reporting_enabled(Some(&json!({}))));
        assert!(reporting_enabled(Some(&json!({ "crash_reporting": true }))));
    }

    #[test]
    fn malformed_store_fails_open() {
        // A non-bool value or a non-object store must not silently disable
        // reporting (fail-open), matching the disk-read fallback.
        assert!(reporting_enabled(Some(
            &json!({ "crash_reporting": "false" })
        )));
        assert!(reporting_enabled(Some(&json!([1, 2, 3]))));
    }
}
