use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext as _, Entity, TestAppContext};
use semver::Version;
use tokio::runtime::Runtime;
use turnout_updater::test_support::{
    FakeRunner, FakeServer, Reply, fixture, fixture_name, fixture_text, manifest_json, test_config,
};
use turnout_updater::{BundleKind, Error, InstallContext, Target, Updater};

use super::view::{chip_label, prompt_message, status_line};
use super::*;

const MANIFEST_PATH: &str = "/latest.json";
const PAYLOAD_PATH: &str = "/download/Turnout.bin";
/// The version the signed fixtures carry.
const OFFERED: Version = Version::new(1, 2, 3);
/// The version `test_config` runs as.
const RUNNING: Version = Version::new(1, 0, 0);
/// Bytes of a stalled reply sent before it stops.
const STALLED_PREFIX: usize = 8;
const RUNTIME_THREADS: usize = 2;
const ONE_SECOND: Duration = Duration::from_secs(1);
const REQUEST_POLL: Duration = Duration::from_millis(10);

/// Settings held in memory.
#[derive(Default)]
struct MemorySettings(RefCell<HashMap<String, bool>>);

impl MemorySettings {
    fn with(key: &str, value: bool) -> Self {
        let settings = Self::default();
        settings.0.borrow_mut().insert(key.to_owned(), value);
        settings
    }
}

impl SettingsStore for MemorySettings {
    fn bool(&self, key: &str) -> Option<bool> {
        self.0.borrow().get(key).copied()
    }

    fn set_bool(&self, key: &str, value: bool) -> io::Result<()> {
        self.0.borrow_mut().insert(key.to_owned(), value);
        Ok(())
    }
}

fn platform_key(bundle: BundleKind) -> String {
    Target::current(bundle)
        .expect("supported test platform")
        .keys()
        .remove(0)
}

/// A fake release server, a recording command runner and a tokio runtime, around one
/// `AutoUpdater` for `bundle`.
struct Harness {
    server: FakeServer,
    downloads: tempfile::TempDir,
    apps: tempfile::TempDir,
    runner: FakeRunner,
    runtime: Option<Runtime>,
    settings: Rc<MemorySettings>,
    bundle: BundleKind,
}

impl Harness {
    fn new(bundle: BundleKind) -> Self {
        Self::with_settings(bundle, MemorySettings::default())
    }

    fn with_settings(bundle: BundleKind, settings: MemorySettings) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(RUNTIME_THREADS)
            .enable_all()
            .build()
            .expect("tokio runtime");
        Self {
            server: FakeServer::start(),
            downloads: tempfile::tempdir().expect("temp dir"),
            apps: tempfile::tempdir().expect("temp dir"),
            runner: FakeRunner::exiting(0),
            runtime: Some(runtime),
            settings: Rc::new(settings),
            bundle,
        }
    }

    fn runtime(&self) -> tokio::runtime::Handle {
        self.runtime.as_ref().expect("runtime").handle().clone()
    }

    fn exe(&self) -> PathBuf {
        self.apps.path().join("turnout-tauri")
    }

    fn appimage(&self) -> PathBuf {
        self.apps.path().join("Turnout.AppImage")
    }

    fn context(&self) -> InstallContext {
        let appimage =
            (self.bundle == BundleKind::AppImage).then(|| self.appimage().into_os_string());
        InstallContext::from_parts(self.bundle, self.exe(), appimage, Vec::new())
    }

    fn updater(&self) -> Updater {
        Updater::with_runner(
            test_config(self.server.url(MANIFEST_PATH), self.downloads.path()),
            self.context(),
            Box::new(self.runner.clone()),
        )
        .expect("updater")
    }

    fn auto_updater(&self, schedule: Schedule, cx: &mut TestAppContext) -> Entity<AutoUpdater> {
        let updater = self.updater();
        let runtime = self.runtime();
        let settings: Rc<dyn SettingsStore> = self.settings.clone();
        cx.new(|cx| AutoUpdater::new(Ok(updater), runtime, settings, schedule, cx))
    }

    /// Publishes `version` with this bundle's signed fixture and signature.
    fn publish(&self, version: &Version) {
        let name = fixture_name(self.bundle);
        let url = self.server.url(PAYLOAD_PATH);
        let signature = fixture_text(&format!("{name}.sig.b64"));
        self.server.route(
            MANIFEST_PATH,
            Reply::Ok(manifest_json(
                version,
                &[(&platform_key(self.bundle), &url, &signature)],
            )),
        );
        self.server.route(PAYLOAD_PATH, Reply::Ok(fixture(name)));
    }

    fn manifest_requests(&self) -> usize {
        self.server
            .requests()
            .iter()
            .filter(|request| request.path == MANIFEST_PATH)
            .count()
    }

    fn stored_toggle(&self) -> Option<bool> {
        self.settings.bool(CHECK_FOR_UPDATES_KEY)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// A schedule whose automatic checks never come up during a test.
fn manual_only() -> Schedule {
    Schedule {
        first_check: Duration::from_hours(24 * 365),
        interval: Duration::from_hours(24 * 365),
    }
}

/// Lets the test wait on the tokio runtime's threads in real time.
fn allow_network(cx: &TestAppContext) {
    cx.executor().allow_parking();
}

/// Waits until the updater's status satisfies `ready`, woken by its notifications.
async fn wait_for(
    updater: &Entity<AutoUpdater>,
    cx: &mut TestAppContext,
    ready: impl Fn(&UpdateStatus) -> bool + 'static,
) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = RefCell::new(Some(sender));
    let ready = Rc::new(ready);
    let check = Rc::clone(&ready);
    let _observe = cx.update(|cx| {
        cx.observe(updater, move |updater, cx| {
            if check(updater.read(cx).status())
                && let Some(sender) = sender.borrow_mut().take()
            {
                let _ = sender.send(());
            }
        })
    });
    if updater.read_with(cx, |updater, _| ready(updater.status())) {
        return;
    }
    receiver.await.expect("updater released while waiting");
}

/// Waits until the server has received `count` requests for `path`. The server has no
/// signal for this, so it looks again every [`REQUEST_POLL`]; the test scheduler fails
/// the test if the wait passes its own deadline.
async fn wait_for_requests(harness: &Harness, path: &str, count: usize, cx: &TestAppContext) {
    while harness
        .server
        .requests()
        .iter()
        .filter(|request| request.path == path)
        .count()
        < count
    {
        cx.executor().timer(REQUEST_POLL).await;
    }
}

fn is_idle(status: &UpdateStatus) -> bool {
    matches!(status, UpdateStatus::Idle)
}

fn is_available(status: &UpdateStatus) -> bool {
    matches!(status, UpdateStatus::Available { .. })
}

fn is_errored(step: FailedStep) -> impl Fn(&UpdateStatus) -> bool {
    move |status| matches!(status, UpdateStatus::Errored { step: failed, .. } if *failed == step)
}

fn status(updater: &Entity<AutoUpdater>, cx: &TestAppContext) -> UpdateStatus {
    updater.read_with(cx, |updater, _| updater.status().clone())
}

fn offered_version(updater: &Entity<AutoUpdater>, cx: &TestAppContext) -> Option<Version> {
    match status(updater, cx) {
        UpdateStatus::Available { update } => Some(update.version.clone()),
        _ => None,
    }
}

/// Records every event the updater emits.
fn record_events(
    updater: &Entity<AutoUpdater>,
    cx: &mut TestAppContext,
) -> Rc<RefCell<Vec<UpdateEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    cx.update(|cx| {
        cx.subscribe(updater, move |_, event: &UpdateEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    events
}

/// Every status the updater passes through from now on.
fn record_statuses(
    updater: &Entity<AutoUpdater>,
    cx: &mut TestAppContext,
) -> Rc<RefCell<Vec<UpdateStatus>>> {
    let statuses = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&statuses);
    cx.update(|cx| {
        cx.observe(updater, move |updater, cx| {
            sink.borrow_mut().push(updater.read(cx).status().clone());
        })
        .detach();
    });
    statuses
}

fn poll(updater: &Entity<AutoUpdater>, check_type: CheckType, cx: &mut TestAppContext) {
    updater.update(cx, |updater, cx| updater.poll(check_type, cx));
}

#[gpui::test]
async fn the_first_check_comes_after_the_startup_delay(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(Schedule::default(), cx);
    let events = record_events(&updater, cx);

    cx.executor()
        .advance_clock(FIRST_CHECK_DELAY.saturating_sub(ONE_SECOND));
    assert!(is_idle(&status(&updater, cx)));
    assert_eq!(harness.manifest_requests(), 0);

    cx.executor().advance_clock(ONE_SECOND);
    assert!(matches!(status(&updater, cx), UpdateStatus::Checking));
    wait_for(&updater, cx, is_available).await;

    assert_eq!(offered_version(&updater, cx), Some(OFFERED));
    assert_eq!(*events.borrow(), vec![UpdateEvent::Available(OFFERED)]);
    assert_eq!(
        harness.runner.calls(),
        Vec::new(),
        "nothing installs without consent"
    );
}

#[gpui::test]
async fn checks_again_every_hour_and_stays_quiet_when_up_to_date(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&RUNNING);
    let updater = harness.auto_updater(Schedule::default(), cx);
    let events = record_events(&updater, cx);

    cx.executor().advance_clock(FIRST_CHECK_DELAY);
    wait_for(&updater, cx, is_idle).await;
    assert_eq!(harness.manifest_requests(), 1);

    // Waiting above let the test clock run on in real time, so stop well short of the hour.
    cx.executor().advance_clock(CHECK_INTERVAL / 2);
    assert_eq!(harness.manifest_requests(), 1);
    cx.executor().advance_clock(CHECK_INTERVAL / 2);
    assert!(matches!(status(&updater, cx), UpdateStatus::Checking));
    wait_for(&updater, cx, is_idle).await;

    assert_eq!(harness.manifest_requests(), 2);
    assert_eq!(*events.borrow(), Vec::new());
}

#[gpui::test]
async fn a_missing_manifest_stays_quiet_and_checks_again_next_hour(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.server.route(MANIFEST_PATH, Reply::Status(404));
    let updater = harness.auto_updater(Schedule::default(), cx);
    let events = record_events(&updater, cx);

    cx.executor().advance_clock(FIRST_CHECK_DELAY);
    wait_for(&updater, cx, is_idle).await;
    assert_eq!(harness.manifest_requests(), 1);
    assert!(events.borrow().is_empty());
    assert_eq!(chip_label(&status(&updater, cx)), None);

    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, |s| !matches!(s, UpdateStatus::Checking)).await;
    assert_eq!(chip_label(&status(&updater, cx)), None);
    assert_eq!(*events.borrow(), vec![UpdateEvent::UpToDate]);

    harness.publish(&OFFERED);
    cx.executor().advance_clock(CHECK_INTERVAL);
    wait_for(&updater, cx, is_available).await;
    assert_eq!(offered_version(&updater, cx), Some(OFFERED));
}

#[gpui::test]
async fn an_offer_waits_for_the_user_instead_of_rechecking(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(Schedule::default(), cx);

    cx.executor().advance_clock(FIRST_CHECK_DELAY);
    wait_for(&updater, cx, is_available).await;
    cx.executor().advance_clock(CHECK_INTERVAL);

    assert!(is_available(&status(&updater, cx)));
    assert_eq!(harness.manifest_requests(), 1);
}

#[gpui::test]
async fn the_toggle_saves_the_existing_key_and_starts_or_stops_checks(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::with_settings(
        BundleKind::Deb,
        MemorySettings::with(CHECK_FOR_UPDATES_KEY, false),
    );
    harness.publish(&RUNNING);
    let updater = harness.auto_updater(Schedule::default(), cx);

    assert!(!updater.read_with(cx, |updater, _| updater.enabled()));
    cx.executor().advance_clock(CHECK_INTERVAL * 2);
    assert_eq!(harness.manifest_requests(), 0, "off means no checks at all");

    updater.update(cx, |updater, cx| updater.set_enabled(true, cx));
    assert_eq!(harness.stored_toggle(), Some(true));
    cx.executor().advance_clock(FIRST_CHECK_DELAY);
    wait_for(&updater, cx, is_idle).await;
    assert_eq!(harness.manifest_requests(), 1);

    updater.update(cx, |updater, cx| updater.set_enabled(false, cx));
    assert_eq!(harness.stored_toggle(), Some(false));
    cx.executor().advance_clock(CHECK_INTERVAL * 2);
    assert_eq!(harness.manifest_requests(), 1);
}

#[gpui::test]
fn a_missing_key_means_checks_are_on(cx: &mut TestAppContext) {
    let harness = Harness::new(BundleKind::Deb);
    let updater = harness.auto_updater(manual_only(), cx);

    assert!(updater.read_with(cx, |updater, _| updater.enabled()));
    assert_eq!(
        harness.stored_toggle(),
        None,
        "reading never writes the store"
    );
}

#[gpui::test]
async fn a_manual_check_reports_up_to_date_and_failures(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&RUNNING);
    let updater = harness.auto_updater(manual_only(), cx);
    let events = record_events(&updater, cx);

    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_idle).await;
    assert_eq!(*events.borrow(), vec![UpdateEvent::UpToDate]);

    harness.server.route(MANIFEST_PATH, Reply::Status(500));
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_errored(FailedStep::Check)).await;
    assert_eq!(*events.borrow(), vec![UpdateEvent::UpToDate]);
}

#[gpui::test]
async fn a_failed_automatic_check_goes_back_to_idle(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.server.route(MANIFEST_PATH, Reply::Status(500));
    let updater = harness.auto_updater(manual_only(), cx);
    let statuses = record_statuses(&updater, cx);

    poll(&updater, CheckType::Automatic, cx);
    wait_for(&updater, cx, is_idle).await;

    assert_eq!(harness.manifest_requests(), 1);
    assert!(
        !statuses
            .borrow()
            .iter()
            .any(|status| matches!(status, UpdateStatus::Errored { .. }))
    );
}

#[gpui::test]
async fn later_hides_the_version_from_automatic_checks_only(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);

    poll(&updater, CheckType::Automatic, cx);
    wait_for(&updater, cx, is_available).await;
    updater.update(cx, AutoUpdater::dismiss);
    assert!(is_idle(&status(&updater, cx)));

    poll(&updater, CheckType::Automatic, cx);
    wait_for(&updater, cx, |status| {
        !matches!(status, UpdateStatus::Checking)
    })
    .await;
    assert!(is_idle(&status(&updater, cx)));
    assert_eq!(harness.manifest_requests(), 2);

    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    assert_eq!(offered_version(&updater, cx), Some(OFFERED));
}

#[gpui::test]
async fn accepting_installs_and_restarts_from_the_relaunch_path(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    let statuses = record_statuses(&updater, cx);
    let restart = cx.expect_restart();

    updater.update(cx, AutoUpdater::install);
    wait_for(&updater, cx, |status| {
        matches!(status, UpdateStatus::ReadyToRestart { .. })
    })
    .await;
    let (path, _) = restart.await.expect("restarted");

    assert_eq!(path, Some(harness.exe()));
    let calls = harness.runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].program, OsString::from("pkexec"));
    assert_eq!(
        calls[0].args[..2],
        [OsString::from("dpkg"), OsString::from("-i")]
    );
    let steps: Vec<&'static str> = statuses.borrow().iter().map(step_name).collect();
    assert_eq!(steps.first(), Some(&"downloading"));
    assert!(steps.contains(&"installing"), "{steps:?}");
    assert_eq!(steps.last(), Some(&"ready"));
    // The fresh check before downloading, and the download.
    assert_eq!(harness.manifest_requests(), 2);
    assert!(harness.server.was_requested(PAYLOAD_PATH));
}

#[cfg(feature = "test-support")]
#[gpui::test]
async fn accepting_offers_installs_without_the_prompt(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    updater.update(cx, |updater, _| updater.accept_offers = true);
    let restart = cx.expect_restart();

    poll(&updater, CheckType::Automatic, cx);
    let (path, _) = restart.await.expect("restarted");

    assert_eq!(path, Some(harness.exe()));
    assert!(matches!(
        status(&updater, cx),
        UpdateStatus::ReadyToRestart { version } if version == OFFERED
    ));
    assert_eq!(harness.runner.calls().len(), 1, "one package install");
}

fn step_name(status: &UpdateStatus) -> &'static str {
    match status {
        UpdateStatus::Idle => "idle",
        UpdateStatus::Checking => "checking",
        UpdateStatus::Available { .. } => "available",
        UpdateStatus::Downloading { .. } => "downloading",
        UpdateStatus::Installing { .. } => "installing",
        UpdateStatus::ReadyToRestart { .. } => "ready",
        UpdateStatus::InstallerLaunched { .. } => "installer",
        UpdateStatus::Errored { .. } => "errored",
    }
}

#[cfg(unix)]
#[gpui::test]
async fn an_appimage_restarts_from_appimage_env(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::AppImage);
    std::fs::write(harness.appimage(), b"\x7fELF installed").expect("write");
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    let restart = cx.expect_restart();

    updater.update(cx, AutoUpdater::install);
    let (path, _) = restart.await.expect("restarted");

    assert_eq!(path, Some(harness.appimage()));
    assert_eq!(
        std::fs::read(harness.appimage()).expect("read"),
        fixture(fixture_name(BundleKind::AppImage))
    );
}

#[gpui::test]
async fn an_appimage_without_appimage_env_asks_for_a_manual_download(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::AppImage);
    harness.publish(&OFFERED);
    let context = InstallContext::from_parts(BundleKind::AppImage, harness.exe(), None, Vec::new());
    let updater = Updater::with_runner(
        test_config(harness.server.url(MANIFEST_PATH), harness.downloads.path()),
        context,
        Box::new(harness.runner.clone()),
    )
    .expect("updater");
    let runtime = harness.runtime();
    let settings: Rc<dyn SettingsStore> = harness.settings.clone();
    let updater = cx.new(|cx| AutoUpdater::new(Ok(updater), runtime, settings, manual_only(), cx));
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;

    updater.update(cx, AutoUpdater::install);
    wait_for(&updater, cx, is_errored(FailedStep::Install)).await;

    let UpdateStatus::Errored { error, .. } = status(&updater, cx) else {
        unreachable!("waited for an error");
    };
    assert!(matches!(*error, Error::ManualUpdate(_)), "{error}");
    assert!(!harness.server.was_requested(PAYLOAD_PATH));
}

#[gpui::test]
async fn a_windows_installer_quits_the_app_instead_of_restarting(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Nsis);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;

    updater.update(cx, AutoUpdater::install);
    wait_for(&updater, cx, |status| {
        matches!(status, UpdateStatus::InstallerLaunched { .. })
    })
    .await;

    let calls = harness.runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].shell_execute);
    assert_eq!(
        calls[0].args,
        vec![OsString::from("/P /UPDATE /R /ARGS")],
        "passive update that relaunches the app"
    );
}

#[gpui::test]
async fn a_tampered_download_fails_after_consent_and_installs_nothing(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let mut tampered = fixture(fixture_name(BundleKind::Deb));
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    harness.server.route(PAYLOAD_PATH, Reply::Ok(tampered));
    let updater = harness.auto_updater(manual_only(), cx);
    let events = record_events(&updater, cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;

    updater.update(cx, AutoUpdater::install);
    wait_for(&updater, cx, is_errored(FailedStep::Install)).await;

    assert_eq!(harness.runner.calls(), Vec::new());
    assert_eq!(
        *events.borrow(),
        vec![UpdateEvent::Available(OFFERED), UpdateEvent::InstallFailed]
    );
    updater.update(cx, AutoUpdater::dismiss);
    assert!(is_idle(&status(&updater, cx)));
}

#[gpui::test]
async fn a_manual_check_takes_over_one_in_flight_and_wake_restarts_it(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    let body = manifest_json(&RUNNING, &[]);
    harness.server.route(
        MANIFEST_PATH,
        Reply::Stall {
            body,
            sent: STALLED_PREFIX,
        },
    );
    let updater = harness.auto_updater(manual_only(), cx);

    poll(&updater, CheckType::Automatic, cx);
    wait_for_requests(&harness, MANIFEST_PATH, 1, cx).await;
    poll(&updater, CheckType::Manual, cx);
    assert!(matches!(status(&updater, cx), UpdateStatus::Checking));
    assert_eq!(
        updater.read_with(cx, |updater, _| updater.check_type),
        CheckType::Manual
    );

    updater.update(cx, |updater, cx| updater.set_enabled(false, cx));
    assert!(matches!(status(&updater, cx), UpdateStatus::Checking));
    harness.server.route(MANIFEST_PATH, Reply::Status(500));
    updater.update(cx, AutoUpdater::handle_wake);
    wait_for(&updater, cx, is_errored(FailedStep::Check)).await;

    assert_eq!(
        harness.manifest_requests(),
        2,
        "one stalled check, one after the wake"
    );
}

#[gpui::test]
async fn wake_restarts_a_stalled_download(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    let payload = fixture(fixture_name(BundleKind::Deb));
    harness.server.route(
        PAYLOAD_PATH,
        Reply::Stall {
            body: payload.clone(),
            sent: STALLED_PREFIX,
        },
    );

    updater.update(cx, AutoUpdater::install);
    wait_for_requests(&harness, PAYLOAD_PATH, 1, cx).await;
    assert!(matches!(
        status(&updater, cx),
        UpdateStatus::Downloading { .. }
    ));
    updater.update(cx, |updater, cx| updater.set_enabled(false, cx));
    assert!(matches!(
        status(&updater, cx),
        UpdateStatus::Downloading { .. }
    ));
    harness.server.route(PAYLOAD_PATH, Reply::Ok(payload));
    updater.update(cx, AutoUpdater::handle_wake);
    wait_for(&updater, cx, |status| {
        matches!(status, UpdateStatus::ReadyToRestart { .. })
    })
    .await;

    assert_eq!(harness.runner.calls().len(), 1);
    assert_eq!(
        harness
            .server
            .requests()
            .iter()
            .filter(|request| request.path == PAYLOAD_PATH)
            .count(),
        2,
        "the stalled download, then the one after the wake"
    );
}

#[gpui::test]
fn wake_never_interrupts_an_install(cx: &mut TestAppContext) {
    let harness = Harness::new(BundleKind::Deb);
    let updater = harness.auto_updater(manual_only(), cx);
    updater.update(cx, |updater, cx| {
        updater.set_status(UpdateStatus::Installing { version: OFFERED }, cx);
        updater.handle_wake(cx);
    });

    assert!(matches!(
        status(&updater, cx),
        UpdateStatus::Installing { .. }
    ));
    assert_eq!(harness.server.requests().len(), 0);
}

#[gpui::test]
fn an_install_that_cannot_update_reports_only_manual_checks(cx: &mut TestAppContext) {
    let harness = Harness::new(BundleKind::Deb);
    let runtime = harness.runtime();
    let settings: Rc<dyn SettingsStore> = harness.settings.clone();
    let updater = cx.new(|cx| {
        AutoUpdater::new(
            Err(Error::UnpatchedBundleMarker),
            runtime,
            settings,
            manual_only(),
            cx,
        )
    });

    poll(&updater, CheckType::Automatic, cx);
    assert!(is_idle(&status(&updater, cx)));
    poll(&updater, CheckType::Manual, cx);

    let UpdateStatus::Errored { error, step } = status(&updater, cx) else {
        panic!("a manual check reports why updates are unavailable");
    };
    assert_eq!(step, FailedStep::Check);
    assert!(matches!(*error, Error::UnpatchedBundleMarker));
}

#[gpui::test]
async fn the_menu_action_runs_a_manual_check(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&RUNNING);
    let updater = harness.auto_updater(manual_only(), cx);
    let events = record_events(&updater, cx);
    cx.update(|cx| init(updater.clone(), cx));

    cx.update(|cx| cx.dispatch_action(&CheckForUpdates));
    wait_for(&updater, cx, is_idle).await;

    assert_eq!(*events.borrow(), vec![UpdateEvent::UpToDate]);
    assert_eq!(harness.manifest_requests(), 1);
}

#[test]
fn texts_follow_the_status() {
    let downloading = UpdateStatus::Downloading {
        version: OFFERED,
        progress: Some(0.4),
    };
    assert_eq!(
        chip_label(&downloading).as_deref(),
        Some("Downloading 1.2.3 (40%)")
    );
    assert_eq!(chip_label(&UpdateStatus::Idle), None);
    assert_eq!(chip_label(&UpdateStatus::Checking), None);
    assert_eq!(
        chip_label(&UpdateStatus::ReadyToRestart { version: OFFERED }).as_deref(),
        Some("Restart to update to 1.2.3")
    );
    assert_eq!(
        prompt_message(&OFFERED),
        "Version 1.2.3 is available. Download and install?"
    );
    assert_eq!(
        status_line(&UpdateStatus::Idle, true).as_deref(),
        Some("You're running the latest version.")
    );
    let failed = UpdateStatus::Errored {
        error: Arc::new(Error::UnsupportedInstall),
        step: FailedStep::Install,
    };
    assert_eq!(
        status_line(&failed, false).as_deref(),
        Some("Update failed: updates are not supported for this kind of install")
    );
}

#[test]
fn progress_needs_a_total() {
    let progress = DownloadProgress::default();
    assert_eq!(progress.fraction(), None);
    progress.record(turnout_updater::Progress {
        downloaded: 50,
        total: Some(200),
    });
    assert_eq!(progress.fraction(), Some(0.25));
    progress.record(turnout_updater::Progress {
        downloaded: 50,
        total: None,
    });
    assert_eq!(progress.fraction(), None);
}

/// The chip and consent prompt share the main window. Settings has its own window.
struct Panel {
    chip: Entity<UpdateChip>,
    prompt: Entity<UpdatePrompt>,
}

impl gpui::Render for Panel {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        gpui::div()
            .flex()
            .flex_col()
            .child(self.chip.clone())
            .child(self.prompt.clone())
    }
}

fn open_panel(updater: &Entity<AutoUpdater>, cx: &mut TestAppContext) -> gpui::AnyWindowHandle {
    cx.update(gpui_kit::init);
    let updater = updater.clone();
    let window = cx.add_window(|window, cx| {
        let panel = cx.new(|cx| Panel {
            chip: chip(&updater, cx),
            prompt: prompt(&updater, cx),
        });
        gpui_kit::base::Root::new(panel, window, cx)
    });
    window.into()
}

fn open_settings(updater: &Entity<AutoUpdater>, cx: &mut TestAppContext) -> gpui::AnyWindowHandle {
    cx.update(gpui_kit::init);
    cx.add_window(|window, cx| {
        let settings = settings_section(updater, cx);
        gpui_kit::base::Root::new(settings, window, cx)
    })
    .into()
}

/// Draws a frame of `window` and runs `act` on it.
fn in_window<R>(
    window: gpui::AnyWindowHandle,
    cx: &mut TestAppContext,
    act: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> R,
) -> R {
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx)
    })
    .expect("window open")
}

#[gpui::test]
async fn later_on_the_prompt_dismisses_the_offer(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    let window = open_panel(&updater, cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;

    in_window(window, cx, |window, cx| {
        assert!(window.try_find(view::INSTALL_ID).is_some());
        assert!(window.try_find(view::CHIP_ID).is_some());
        window.click(view::LATER_ID, cx);
    });

    assert!(is_idle(&status(&updater, cx)));
    in_window(window, cx, |window, _| {
        assert!(window.try_find(view::INSTALL_ID).is_none());
        assert!(window.try_find(view::CHIP_ID).is_none());
    });
    assert_eq!(harness.runner.calls(), Vec::new());
}

#[gpui::test]
async fn install_and_restart_on_the_prompt_installs(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    let window = open_panel(&updater, cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    let restart = cx.expect_restart();

    in_window(window, cx, |window, cx| window.click(view::INSTALL_ID, cx));
    let (path, _) = restart.await.expect("restarted");

    assert_eq!(path, Some(harness.exe()));
    assert_eq!(harness.runner.calls().len(), 1);
}

#[gpui::test]
fn the_settings_switch_writes_check_for_updates(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let harness = Harness::new(BundleKind::Deb);
    let updater = harness.auto_updater(manual_only(), cx);
    let window = open_settings(&updater, cx);

    in_window(window, cx, |window, cx| {
        assert_eq!(window.find(view::TOGGLE_ID).checked(), Some(true));
        window.click(view::TOGGLE_ID, cx);
    });

    assert_eq!(harness.stored_toggle(), Some(false));
    assert!(!updater.read_with(cx, |updater, _| updater.enabled()));
    assert!(updater.read_with(cx, |updater, _| updater.poll_task.is_none()));
    in_window(window, cx, |window, cx| {
        assert_eq!(window.find(view::TOGGLE_ID).checked(), Some(false));
        window.click(view::TOGGLE_ID, cx);
    });
    assert_eq!(harness.stored_toggle(), Some(true));
    assert!(updater.read_with(cx, |updater, _| updater.poll_task.is_some()));
}

#[gpui::test]
fn production_reads_this_binary_and_the_saved_toggle(cx: &mut TestAppContext) {
    let harness = Harness::with_settings(
        BundleKind::Deb,
        MemorySettings::with(CHECK_FOR_UPDATES_KEY, false),
    );
    let runtime = harness.runtime();
    let settings: Rc<dyn SettingsStore> = harness.settings.clone();
    let updater = cx.new(|cx| AutoUpdater::production(runtime, settings, cx));

    updater.read_with(cx, |updater, _| {
        assert!(!updater.enabled());
        assert!(updater.poll_task.is_none());
        assert_eq!(updater.current_version(), APP_VERSION);
        assert_eq!(updater.schedule, Schedule::default());
        // A test binary's bundle marker is never patched; macOS is always an app bundle.
        if cfg!(target_os = "macos") {
            assert!(updater.updater.is_ok());
        } else {
            assert!(matches!(
                updater.updater.as_ref().map_err(|error| &**error),
                Err(Error::UnpatchedBundleMarker)
            ));
        }
    });
}

#[gpui::test]
async fn disabling_cancels_a_stalled_automatic_check_before_wake(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.server.route(
        MANIFEST_PATH,
        Reply::Stall {
            body: manifest_json(&OFFERED, &[]),
            sent: STALLED_PREFIX,
        },
    );
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Automatic, cx);
    wait_for_requests(&harness, MANIFEST_PATH, 1, cx).await;
    harness.publish(&OFFERED);
    updater.update(cx, |updater, cx| {
        updater.set_enabled(false, cx);
        updater.handle_wake(cx);
        assert!(updater.pending.is_none());
        assert!(is_idle(updater.status()));
    });
    assert_eq!(harness.manifest_requests(), 1);
}

#[gpui::test]
async fn a_withdrawn_offer_never_starts_the_download(cx: &mut TestAppContext) {
    allow_network(cx);
    for reply in [
        Reply::Status(204),
        Reply::Status(410),
        Reply::Ok(manifest_json(&OFFERED, &[])),
    ] {
        let harness = Harness::new(BundleKind::Deb);
        harness.publish(&OFFERED);
        let updater = harness.auto_updater(manual_only(), cx);
        poll(&updater, CheckType::Manual, cx);
        wait_for(&updater, cx, is_available).await;
        harness.server.route(MANIFEST_PATH, reply);
        updater.update(cx, AutoUpdater::install);
        wait_for(&updater, cx, |s| {
            !matches!(s, UpdateStatus::Downloading { .. })
        })
        .await;
        assert!(!harness.server.was_requested(PAYLOAD_PATH));
        assert!(is_idle(&status(&updater, cx)));
        assert!(updater.read_with(cx, |u, _| u.pending.is_none() && u.progress_task.is_none()));
    }
}

#[gpui::test]
async fn wake_honours_a_withdrawal_during_download(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    harness.server.route(
        PAYLOAD_PATH,
        Reply::Stall {
            body: fixture("Turnout.deb"),
            sent: STALLED_PREFIX,
        },
    );
    updater.update(cx, AutoUpdater::install);
    wait_for_requests(&harness, PAYLOAD_PATH, 1, cx).await;
    harness.publish(&RUNNING);
    updater.update(cx, AutoUpdater::handle_wake);
    wait_for(&updater, cx, |s| {
        !matches!(s, UpdateStatus::Downloading { .. })
    })
    .await;
    assert!(is_idle(&status(&updater, cx)));
    assert_eq!(
        harness
            .server
            .requests()
            .iter()
            .filter(|r| r.path == PAYLOAD_PATH)
            .count(),
        1
    );
    assert_eq!(harness.runner.calls(), Vec::new());
}

#[gpui::test]
async fn a_transient_recheck_failure_retries_the_manifest_only(cx: &mut TestAppContext) {
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    poll(&updater, CheckType::Manual, cx);
    wait_for(&updater, cx, is_available).await;
    harness.server.route(MANIFEST_PATH, Reply::Status(503));
    updater.update(cx, AutoUpdater::install);
    wait_for(&updater, cx, |s| {
        !matches!(s, UpdateStatus::Downloading { .. })
    })
    .await;
    assert!(!harness.server.was_requested(PAYLOAD_PATH));
    assert_eq!(harness.manifest_requests(), 3);
    assert!(is_errored(FailedStep::Install)(&status(&updater, cx)));
}

#[gpui::test]
async fn settings_alone_can_defer_then_install_a_manual_offer(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use turnout_app::ui::settings::updates::CHECK_NOW_ID;
    allow_network(cx);
    let harness = Harness::new(BundleKind::Deb);
    harness.publish(&OFFERED);
    let updater = harness.auto_updater(manual_only(), cx);
    let window = open_settings(&updater, cx);
    in_window(window, cx, |window, cx| window.click(CHECK_NOW_ID, cx));
    wait_for(&updater, cx, is_available).await;
    in_window(window, cx, |window, cx| window.click(view::LATER_ID, cx));
    assert!(is_idle(&status(&updater, cx)));
    assert!(!harness.server.was_requested(PAYLOAD_PATH));
    in_window(window, cx, |window, cx| window.click(CHECK_NOW_ID, cx));
    wait_for(&updater, cx, is_available).await;
    let restart = cx.expect_restart();
    in_window(window, cx, |window, cx| window.click(view::INSTALL_ID, cx));
    assert_eq!(restart.await.expect("restarted").0, Some(harness.exe()));
    assert_eq!(harness.runner.calls().len(), 1);
}
