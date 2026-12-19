use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use minisign_verify::Error as MinisignError;
use semver::Version;

use super::*;
use crate::bundle::InstallContext;
use crate::install::InstallOutcome;
use crate::target::BundleKind;
use crate::test_support::{
    FakeRunner, FakeServer, Reply, fixture, fixture_name, fixture_text, manifest_json, test_config,
};
use crate::verify::TrustedKey;

const SIGNED_VERSION: Version = Version::new(1, 2, 3);
const MANIFEST_PATH: &str = "/latest.json";
const PAYLOAD_PATH: &str = "/download/Turnout.bin";
const STALL_READ_TIMEOUT: Duration = Duration::from_millis(300);

const ALL_BUNDLES: [BundleKind; 6] = [
    BundleKind::App,
    BundleKind::Nsis,
    BundleKind::Msi,
    BundleKind::AppImage,
    BundleKind::Deb,
    BundleKind::Rpm,
];

/// A context whose install path exists in `dir` where the install touches it.
fn context(bundle: BundleKind, dir: &Path) -> InstallContext {
    let (exe, appimage) = match bundle {
        BundleKind::App => (dir.join("Turnout.app/Contents/MacOS/turnout-tauri"), None),
        BundleKind::AppImage => (
            dir.join("mount/usr/bin/turnout-tauri"),
            Some(dir.join("Turnout.AppImage").into_os_string()),
        ),
        _ => (dir.join("turnout-tauri"), None),
    };
    InstallContext::from_parts(bundle, exe, appimage, Vec::new())
}

fn current_key(bundle: BundleKind) -> String {
    Target::current(bundle)
        .expect("supported test platform")
        .keys()
        .remove(0)
}

struct Harness {
    server: FakeServer,
    downloads: tempfile::TempDir,
    apps: tempfile::TempDir,
    runner: FakeRunner,
}

impl Harness {
    fn new() -> Self {
        Self {
            server: FakeServer::start(),
            downloads: tempfile::tempdir().expect("temp dir"),
            apps: tempfile::tempdir().expect("temp dir"),
            runner: FakeRunner::exiting(0),
        }
    }

    fn config(&self) -> UpdaterConfig {
        test_config(self.server.url(MANIFEST_PATH), self.downloads.path())
    }

    fn updater(&self, bundle: BundleKind) -> Updater {
        self.updater_with(bundle, self.config())
    }

    fn updater_with(&self, bundle: BundleKind, config: UpdaterConfig) -> Updater {
        Updater::with_runner(
            config,
            context(bundle, self.apps.path()),
            Box::new(self.runner.clone()),
        )
        .expect("updater")
    }

    /// Publishes `version` with one entry under `key` pointing at `PAYLOAD_PATH`.
    fn publish(&self, version: &Version, key: &str, signature: &str) {
        let url = self.server.url(PAYLOAD_PATH);
        self.server.route(
            MANIFEST_PATH,
            Reply::Ok(manifest_json(version, &[(key, &url, signature)])),
        );
    }

    /// Publishes the signed fixture for `bundle` as version 1.2.3.
    fn publish_fixture(&self, bundle: BundleKind) {
        let name = fixture_name(bundle);
        self.publish(
            &SIGNED_VERSION,
            &current_key(bundle),
            &fixture_text(&format!("{name}.sig.b64")),
        );
        self.server.route(PAYLOAD_PATH, Reply::Ok(fixture(name)));
    }

    fn downloads_left(&self) -> usize {
        std::fs::read_dir(self.downloads.path())
            .expect("read dir")
            .count()
    }
}

async fn check_some(updater: &Updater) -> Update {
    updater.check().await.expect("check").expect("an update")
}

#[tokio::test]
async fn check_finds_a_newer_release_for_this_platform() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);

    let update = check_some(&harness.updater(BundleKind::Deb)).await;

    assert_eq!(update.version, SIGNED_VERSION);
    assert_eq!(update.key, current_key(BundleKind::Deb));
    assert_eq!(update.url, harness.server.url(PAYLOAD_PATH));
    assert_eq!(update.notes.as_deref(), Some(""));
    let request = &harness.server.requests()[0];
    assert_eq!(request.path, MANIFEST_PATH);
    assert_eq!(
        request.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        request.headers.get("user-agent").map(String::as_str),
        Some("Turnout/1.0.0")
    );
}

#[tokio::test]
async fn check_needs_a_strictly_greater_version() {
    let harness = Harness::new();
    for version in ["1.0.0", "0.9.9", "1.0.0-rc.1", "0.8.0"] {
        // No entry for this platform either: an old release is still not an error.
        harness.publish(
            &Version::parse(version).expect("version"),
            "other-target",
            "sig",
        );
        assert!(
            harness
                .updater(BundleKind::Deb)
                .check()
                .await
                .expect("check")
                .is_none(),
            "{version}"
        );
    }
    for version in ["1.0.1", "1.1.0-beta.1", "2.0.0"] {
        harness.publish(
            &Version::parse(version).expect("version"),
            &current_key(BundleKind::Deb),
            "sig",
        );
        let update = check_some(&harness.updater(BundleKind::Deb)).await;
        assert_eq!(update.version.to_string(), version);
    }
}

#[tokio::test]
async fn check_compares_prereleases_by_semver() {
    let harness = Harness::new();
    let mut config = harness.config();
    config.current_version = Version::parse("1.0.0-rc.1").expect("version");
    let updater = harness.updater_with(BundleKind::Nsis, config);
    harness.publish(
        &Version::parse("1.0.0-rc.2").expect("version"),
        &current_key(BundleKind::Nsis),
        "sig",
    );
    assert_eq!(check_some(&updater).await.version.to_string(), "1.0.0-rc.2");
    harness.publish(
        &Version::parse("1.0.0-rc.1").expect("version"),
        &current_key(BundleKind::Nsis),
        "sig",
    );
    assert!(updater.check().await.expect("check").is_none());
}

#[tokio::test]
async fn check_falls_back_to_the_bare_platform_key() {
    let harness = Harness::new();
    let bare = Target::current(BundleKind::Msi)
        .expect("platform")
        .keys()
        .remove(1);
    harness.publish(&SIGNED_VERSION, &bare, "sig");
    assert_eq!(
        check_some(&harness.updater(BundleKind::Msi)).await.key,
        bare
    );
}

#[tokio::test]
async fn check_reports_a_missing_platform() {
    let harness = Harness::new();
    harness.publish(&SIGNED_VERSION, "other-target", "sig");
    let err = harness
        .updater(BundleKind::Rpm)
        .check()
        .await
        .expect_err("no entry");
    assert!(
        matches!(&err, Error::TargetNotFound { tried } if *tried == Target::current(BundleKind::Rpm).expect("platform").keys()),
        "{err}"
    );
}

#[tokio::test]
async fn check_treats_an_absent_manifest_as_up_to_date() {
    let harness = Harness::new();
    let updater = harness.updater(BundleKind::Deb);
    for status in [204, 403, 404, 410] {
        harness.server.route(MANIFEST_PATH, Reply::Status(status));
        assert!(updater.check().await.expect("check").is_none(), "{status}");
    }
}

#[tokio::test]
async fn check_reports_http_errors() {
    let harness = Harness::new();
    harness.server.route(MANIFEST_PATH, Reply::Status(400));
    let err = harness
        .updater(BundleKind::Deb)
        .check()
        .await
        .expect_err("400");
    assert!(
        matches!(err, Error::Status(status) if status == StatusCode::BAD_REQUEST),
        "{err}"
    );
    assert!(!err.is_transient());

    harness.server.route(MANIFEST_PATH, Reply::Status(500));
    let err = harness
        .updater(BundleKind::Deb)
        .check()
        .await
        .expect_err("500");
    assert!(
        matches!(err, Error::Status(status) if status == StatusCode::INTERNAL_SERVER_ERROR),
        "{err}"
    );
    assert!(err.is_transient());

    harness
        .server
        .route(MANIFEST_PATH, Reply::Ok(b"<html>not json</html>".to_vec()));
    let err = harness
        .updater(BundleKind::Deb)
        .check()
        .await
        .expect_err("not json");
    assert!(matches!(err, Error::Manifest(_)), "{err}");
}

#[tokio::test]
async fn check_follows_a_redirect_to_the_manifest() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let mut config = harness.config();
    config.endpoint = harness.server.url("/turnout/latest.json");
    harness.server.route(
        config.endpoint.path(),
        Reply::Redirect(MANIFEST_PATH.to_owned()),
    );
    let update = check_some(&harness.updater_with(BundleKind::Deb, config)).await;
    assert_eq!(update.version, SIGNED_VERSION);
}

#[tokio::test]
async fn check_refuses_an_oversized_manifest() {
    let harness = Harness::new();
    let huge = vec![b' '; usize::try_from(MAX_MANIFEST_BYTES).expect("fits") + 1];
    harness.server.route(MANIFEST_PATH, Reply::NoLength(huge));
    let err = harness
        .updater(BundleKind::Deb)
        .check()
        .await
        .expect_err("too large");
    assert!(matches!(err, Error::TooLarge { .. }), "{err}");
}

#[tokio::test]
async fn downloads_and_verifies_every_bundle_payload() {
    for bundle in ALL_BUNDLES {
        let harness = Harness::new();
        harness.publish_fixture(bundle);
        let updater = harness.updater(bundle);
        let update = check_some(&updater).await;
        let mut seen = Vec::new();

        let package = updater
            .download(&update, |progress| seen.push(progress))
            .await
            .unwrap_or_else(|err| panic!("{bundle:?}: {err}"));

        let expected = fixture(fixture_name(bundle));
        assert_eq!(
            std::fs::read(package.path()).expect("read"),
            expected,
            "{bundle:?}"
        );
        assert_eq!(package.payload(), PayloadKind::for_bundle(bundle));
        assert_eq!(package.version(), &SIGNED_VERSION);
        let total = expected.len() as u64;
        assert!(
            seen.windows(2)
                .all(|pair| pair[0].downloaded < pair[1].downloaded)
        );
        assert_eq!(
            seen.last().copied(),
            Some(Progress {
                downloaded: total,
                total: Some(total)
            })
        );
        let request = harness.server.requests().pop().expect("payload request");
        assert_eq!(request.path, PAYLOAD_PATH);
        assert_eq!(
            request.headers.get("accept").map(String::as_str),
            Some("application/octet-stream")
        );
        drop(package);
        assert_eq!(
            harness.downloads_left(),
            0,
            "dropping the package deletes it"
        );
    }
}

#[tokio::test]
async fn download_follows_a_redirect_like_github() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let url = harness
        .server
        .url("/releases/download/v1.2.3/Turnout_amd64.deb");
    harness
        .server
        .route(url.path(), Reply::Redirect(PAYLOAD_PATH.to_owned()));
    let updater = harness.updater(BundleKind::Deb);
    let mut update = check_some(&updater).await;
    update.url = url;
    let package = updater.download(&update, |_| {}).await.expect("downloads");
    assert_eq!(
        std::fs::read(package.path()).expect("read"),
        fixture("Turnout.deb")
    );
}

/// Runs a download that must fail, and checks that nothing is left behind.
async fn failed_download(harness: &Harness, bundle: BundleKind) -> Error {
    let updater = harness.updater(bundle);
    let update = check_some(&updater).await;
    failed_download_of(harness, &updater, &update).await
}

async fn failed_download_of(harness: &Harness, updater: &Updater, update: &Update) -> Error {
    let err = updater
        .download(update, |_| {})
        .await
        .expect_err("download fails");
    assert_eq!(
        harness.downloads_left(),
        0,
        "the failed download was deleted: {err}"
    );
    err
}

#[tokio::test]
async fn a_missing_payload_is_a_download_error() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    harness.server.route(PAYLOAD_PATH, Reply::Status(404));
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(matches!(err, Error::Status(StatusCode::NOT_FOUND)), "{err}");
}

#[tokio::test]
async fn progress_rises_with_each_chunk_of_a_large_download() {
    let harness = Harness::new();
    harness.publish(
        &SIGNED_VERSION,
        &current_key(BundleKind::Deb),
        &fixture_text("payload.bin.sig.b64"),
    );
    let payload = fixture("payload.bin");
    harness
        .server
        .route(PAYLOAD_PATH, Reply::Ok(payload.clone()));
    let updater = harness.updater(BundleKind::Deb);
    let update = check_some(&updater).await;
    let mut seen = Vec::new();

    // The signature and signed version pass; `payload.bin` is no deb, so the format check
    // is what fails, after the whole body streamed.
    let err = updater
        .download(&update, |progress| seen.push(progress))
        .await
        .expect_err("not a deb");

    assert!(
        matches!(
            err,
            Error::InvalidPayload {
                expected: PayloadKind::Deb
            }
        ),
        "{err}"
    );
    let total = payload.len() as u64;
    assert!(
        seen.len() > 1,
        "a 64 KiB body arrives in several chunks: {seen:?}"
    );
    assert!(
        seen.windows(2)
            .all(|pair| pair[0].downloaded < pair[1].downloaded)
    );
    assert!(seen.iter().all(|progress| progress.total == Some(total)));
    assert_eq!(seen.last().map(|progress| progress.downloaded), Some(total));
    assert_eq!(harness.downloads_left(), 0);
}

#[tokio::test]
async fn a_flipped_byte_fails_verification() {
    for index in [0, 31, 63] {
        let harness = Harness::new();
        harness.publish_fixture(BundleKind::AppImage);
        let mut tampered = fixture(fixture_name(BundleKind::AppImage));
        tampered[index] ^= 0x01;
        harness.server.route(PAYLOAD_PATH, Reply::Ok(tampered));
        let err = failed_download(&harness, BundleKind::AppImage).await;
        assert!(
            matches!(err, Error::Signature(MinisignError::InvalidSignature)),
            "{index}: {err}"
        );
    }
}

#[tokio::test]
async fn a_truncated_body_never_verifies() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let full = fixture("Turnout.deb");
    harness.server.route(
        PAYLOAD_PATH,
        Reply::WrongLength {
            body: full[..full.len() / 2].to_vec(),
            claimed: full.len() as u64,
        },
    );
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(
        matches!(err, Error::Http(_) | Error::LengthMismatch { .. }),
        "{err}"
    );
}

#[tokio::test]
async fn a_short_content_length_never_verifies() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let full = fixture("Turnout.deb");
    let claimed = full.len() as u64 - 8;
    harness.server.route(
        PAYLOAD_PATH,
        Reply::WrongLength {
            body: full,
            claimed,
        },
    );
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(
        matches!(err, Error::Signature(MinisignError::InvalidSignature)),
        "{err}"
    );
}

#[tokio::test]
async fn an_oversized_download_is_refused() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let mut config = harness.config();
    config.max_download_bytes = 32;
    let updater = harness.updater_with(BundleKind::Deb, config);
    let update = check_some(&updater).await;

    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(matches!(err, Error::TooLarge { limit: 32 }), "{err}");

    harness
        .server
        .route(PAYLOAD_PATH, Reply::NoLength(fixture("Turnout.deb")));
    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(matches!(err, Error::TooLarge { limit: 32 }), "{err}");
}

#[tokio::test]
async fn a_download_without_content_length_still_verifies() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Rpm);
    harness
        .server
        .route(PAYLOAD_PATH, Reply::NoLength(fixture("Turnout.rpm")));
    let updater = harness.updater(BundleKind::Rpm);
    let update = check_some(&updater).await;
    let mut last = None;
    let package = updater
        .download(&update, |progress| last = Some(progress))
        .await
        .expect("downloads");
    assert_eq!(
        std::fs::read(package.path()).expect("read"),
        fixture("Turnout.rpm")
    );
    assert_eq!(last.and_then(|progress| progress.total), None);
}

#[tokio::test]
async fn a_stalled_download_times_out() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::Deb);
    let body = fixture("Turnout.deb");
    harness.server.route(
        PAYLOAD_PATH,
        Reply::Stall {
            sent: body.len() / 2,
            body,
        },
    );
    // Only the download gets the short timeout, so a slow manifest reply on a loaded
    // machine can't trip it.
    let update = check_some(&harness.updater(BundleKind::Deb)).await;
    let mut config = harness.config();
    config.read_timeout = STALL_READ_TIMEOUT;
    let updater = harness.updater_with(BundleKind::Deb, config);
    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(
        matches!(&err, Error::Http(http) if http.is_timeout()),
        "{err}"
    );
    assert!(err.is_transient());
}

#[tokio::test]
async fn a_payload_of_the_wrong_kind_is_refused() {
    // A validly signed MSI served to an NSIS install, as a manifest that only had the bare
    // `windows-x86_64` key (the MSI) would.
    let harness = Harness::new();
    harness.publish(
        &SIGNED_VERSION,
        &current_key(BundleKind::Nsis),
        &fixture_text("Turnout.msi.sig.b64"),
    );
    harness
        .server
        .route(PAYLOAD_PATH, Reply::Ok(fixture("Turnout.msi")));
    let err = failed_download(&harness, BundleKind::Nsis).await;
    assert!(
        matches!(
            err,
            Error::InvalidPayload {
                expected: PayloadKind::NsisExe
            }
        ),
        "{err}"
    );
}

#[tokio::test]
async fn the_signed_version_must_match_the_announced_one() {
    let harness = Harness::new();
    let announced = Version::new(1, 2, 4);
    harness.publish(
        &announced,
        &current_key(BundleKind::Deb),
        &fixture_text("Turnout.deb.sig.b64"),
    );
    harness
        .server
        .route(PAYLOAD_PATH, Reply::Ok(fixture("Turnout.deb")));
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(
        matches!(&err, Error::SignedVersionMismatch { signed, announced } if signed == "1.2.3" && announced == "1.2.4"),
        "{err}"
    );
}

#[tokio::test]
async fn a_signature_without_a_version_is_refused_when_required() {
    let harness = Harness::new();
    harness.publish(
        &SIGNED_VERSION,
        &current_key(BundleKind::Deb),
        &fixture_text("payload.bin.noversion.sig.b64"),
    );
    harness
        .server
        .route(PAYLOAD_PATH, Reply::Ok(fixture("payload.bin")));
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(matches!(err, Error::MissingSignedVersion), "{err}");

    // With the requirement off, the signature and version pass and the format check is
    // what stops this payload.
    let mut config = harness.config();
    config.require_signed_version = false;
    let updater = harness.updater_with(BundleKind::Deb, config);
    let update = check_some(&updater).await;
    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(matches!(err, Error::InvalidPayload { .. }), "{err}");
}

#[tokio::test]
async fn a_legacy_or_foreign_signature_fails_before_downloading() {
    let harness = Harness::new();
    let legacy = fixture_text("payload.bin.legacy.sig.b64");
    harness.publish(&SIGNED_VERSION, &current_key(BundleKind::Deb), &legacy);
    harness
        .server
        .route(PAYLOAD_PATH, Reply::Ok(fixture("payload.bin")));
    let err = failed_download(&harness, BundleKind::Deb).await;
    assert!(
        matches!(err, Error::Signature(MinisignError::UnsupportedLegacyMode)),
        "{err}"
    );

    let mut config = harness.config();
    config.key = TrustedKey::from_tauri_base64(&fixture_text("other.pub.b64")).expect("key");
    harness.publish_fixture(BundleKind::Deb);
    let updater = harness.updater_with(BundleKind::Deb, config);
    let update = check_some(&updater).await;
    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(
        matches!(err, Error::Signature(MinisignError::UnexpectedKeyId)),
        "{err}"
    );

    assert!(!harness.server.was_requested(PAYLOAD_PATH));
}

#[tokio::test]
async fn an_appimage_without_appimage_env_needs_a_manual_update() {
    let harness = Harness::new();
    harness.publish_fixture(BundleKind::AppImage);
    let ctx = InstallContext::from_parts(
        BundleKind::AppImage,
        harness
            .apps
            .path()
            .join("squashfs-root/usr/bin/turnout-tauri"),
        None,
        Vec::new(),
    );
    let updater = Updater::with_runner(harness.config(), ctx, Box::new(harness.runner.clone()))
        .expect("updater");
    // Checking still works, so the app can tell the user an update exists.
    let update = check_some(&updater).await;
    let err = failed_download_of(&harness, &updater, &update).await;
    assert!(matches!(err, Error::ManualUpdate(_)), "{err}");
    assert!(err.to_string().contains(crate::config::RELEASES_PAGE));
    assert!(!harness.server.was_requested(PAYLOAD_PATH));
}

#[tokio::test]
async fn plain_http_is_refused_outside_loopback_tests() {
    let harness = Harness::new();
    let mut config = harness.config();
    config.allow_http_loopback = false;
    let err = harness
        .updater_with(BundleKind::Deb, config)
        .check()
        .await
        .expect_err("insecure");
    assert!(matches!(err, Error::InsecureUrl(_)), "{err}");

    let mut config = harness.config();
    config.endpoint = Url::parse("http://example.com/latest.json").expect("url");
    let err = harness
        .updater_with(BundleKind::Deb, config)
        .check()
        .await
        .expect_err("insecure");
    assert!(matches!(err, Error::InsecureUrl(_)), "{err}");
    assert!(harness.server.requests().is_empty());
}

#[test]
fn production_config_uses_the_release_contract() {
    let config = UpdaterConfig::turnout("v0.8.0").expect("config");
    assert_eq!(config.endpoint.as_str(), crate::config::TURNOUT_ENDPOINT);
    assert_eq!(config.current_version, Version::new(0, 8, 0));
    assert!(config.require_signed_version);
    assert!(!config.allow_http_loopback);
    assert_eq!(config.max_download_bytes, crate::config::MAX_DOWNLOAD_BYTES);
}

#[test]
fn removes_only_stale_download_dirs() {
    let root = tempfile::tempdir().expect("temp dir");
    let stale = root.path().join("Turnout-1.2.3-updater-a1B2c3");
    std::fs::create_dir(&stale).expect("mkdir");
    std::fs::write(stale.join("Turnout-1.2.3-installer.exe"), b"MZ").expect("write");
    let unrelated_dir = root.path().join("Turnout-cache");
    std::fs::create_dir(&unrelated_dir).expect("mkdir");
    let unrelated_file = root.path().join("Turnout-1.2.3-updater-file");
    std::fs::write(&unrelated_file, b"keep").expect("write");

    remove_stale_downloads(root.path());

    assert!(!stale.exists());
    assert!(unrelated_dir.exists());
    assert!(unrelated_file.exists());
}

async fn download_fixture(harness: &Harness, bundle: BundleKind) -> (Updater, VerifiedPackage) {
    harness.publish_fixture(bundle);
    let updater = harness.updater(bundle);
    let update = check_some(&updater).await;
    let package = updater.download(&update, |_| {}).await.expect("downloads");
    (updater, package)
}

#[tokio::test]
async fn installs_a_deb_through_pkexec() {
    let harness = Harness::new();
    let (updater, package) = download_fixture(&harness, BundleKind::Deb).await;
    let path = package.path().to_path_buf();

    let outcome = updater.install(package).expect("installs");

    let calls = harness.runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].program, OsString::from("pkexec"));
    assert_eq!(
        calls[0].args,
        vec![
            OsString::from("dpkg"),
            OsString::from("-i"),
            path.into_os_string()
        ]
    );
    assert_eq!(
        outcome,
        InstallOutcome::RestartRequired {
            relaunch: Some(harness.apps.path().join("turnout-tauri"))
        }
    );
    assert_eq!(harness.downloads_left(), 0);
}

#[tokio::test]
async fn hands_windows_installers_to_shell_execute() {
    for bundle in [BundleKind::Nsis, BundleKind::Msi] {
        let harness = Harness::new();
        let (updater, package) = download_fixture(&harness, bundle).await;
        let path = package.path().to_path_buf();
        assert!(
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(
                    if bundle == BundleKind::Nsis {
                        "Turnout-1.2.3-installer.exe"
                    } else {
                        "Turnout-1.2.3-installer.msi"
                    }
                ))
        );

        let outcome = updater.install(package).expect("launches");

        assert_eq!(outcome, InstallOutcome::InstallerLaunched);
        assert!(path.exists(), "the installer outlives the app");
        let call = &harness.runner.calls()[0];
        assert!(call.shell_execute);
        let params = call.args[0].to_string_lossy().into_owned();
        if bundle == BundleKind::Nsis {
            assert_eq!(call.program, path.clone().into_os_string());
            assert_eq!(params, "/P /UPDATE /R /ARGS");
        } else {
            assert!(call.program.to_string_lossy().ends_with("msiexec.exe"));
            assert_eq!(
                params,
                format!(
                    "/i \"{}\" /passive /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS=\"\"",
                    path.display()
                )
            );
        }
        std::fs::remove_dir_all(path.parent().expect("dir")).expect("cleanup");
    }
}

#[tokio::test]
async fn a_failed_shell_execute_removes_the_installer() {
    let mut harness = Harness::new();
    harness.runner = FakeRunner::exiting(1);
    let (updater, package) = download_fixture(&harness, BundleKind::Nsis).await;
    let err = updater.install(package).expect_err("refused");
    assert!(matches!(err, Error::ShellExecute(_)), "{err}");
    assert_eq!(harness.downloads_left(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn signed_wrong_cpu_payloads_leave_the_install_untouched() {
    for (bundle, suffix, installed) in [
        (
            BundleKind::App,
            "app.tar.gz",
            "Turnout.app/Contents/MacOS/turnout-tauri",
        ),
        (BundleKind::AppImage, "AppImage", "Turnout.AppImage"),
    ] {
        let harness = Harness::new();
        let path = harness.apps.path().join(installed);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, b"installed").expect("write");
        let prefix = if cfg!(target_arch = "aarch64") {
            "Turnout"
        } else {
            "Turnout_arm64"
        };
        harness.publish(
            &SIGNED_VERSION,
            &current_key(bundle),
            &fixture_text(&format!("{prefix}.{suffix}.sig.b64")),
        );
        harness.server.route(
            PAYLOAD_PATH,
            Reply::Ok(fixture(&format!("{prefix}.{suffix}"))),
        );
        let updater = harness.updater(bundle);
        let update = updater.check().await.expect("check").expect("offer");
        let package = updater.download(&update, |_| {}).await.expect("signed");
        let error = updater.install(package).expect_err("wrong CPU");
        assert!(matches!(error, Error::WrongArchitecture), "{error}");
        assert_eq!(std::fs::read(&path).expect("read"), b"installed");
        assert_eq!(harness.runner.calls(), Vec::new());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn installs_an_appimage_over_appimage_env() {
    let harness = Harness::new();
    let appimage = harness.apps.path().join("Turnout.AppImage");
    std::fs::write(&appimage, b"\x7fELF installed").expect("write");
    let (updater, package) = download_fixture(&harness, BundleKind::AppImage).await;

    let outcome = updater.install(package).expect("installs");

    assert_eq!(
        std::fs::read(&appimage).expect("read"),
        fixture(fixture_name(BundleKind::AppImage))
    );
    assert_eq!(
        outcome,
        InstallOutcome::RestartRequired {
            relaunch: Some(appimage)
        }
    );
    assert_eq!(harness.runner.calls(), Vec::new());
}

#[cfg(unix)]
#[tokio::test]
async fn installs_an_app_bundle_in_place() {
    let harness = Harness::new();
    let bundle_dir = harness.apps.path().join("Turnout.app");
    std::fs::create_dir_all(bundle_dir.join("Contents/MacOS")).expect("mkdir");
    std::fs::write(bundle_dir.join("Contents/MacOS/turnout-tauri"), "old").expect("write");
    let (updater, package) = download_fixture(&harness, BundleKind::App).await;

    let outcome = updater.install(package).expect("installs");

    assert_eq!(outcome, InstallOutcome::RestartRequired { relaunch: None });
    assert_eq!(
        std::fs::read_to_string(bundle_dir.join("Contents/Resources/version.txt")).expect("read"),
        "1.2.3\n"
    );
    assert_eq!(harness.runner.calls()[0].program, OsString::from("touch"));
}

#[tokio::test]
async fn install_needs_the_package_of_its_own_bundle_kind() {
    let harness = Harness::new();
    let (_, package) = download_fixture(&harness, BundleKind::Deb).await;
    let rpm = Updater::with_runner(
        harness.config(),
        context(BundleKind::Rpm, harness.apps.path()),
        Box::new(harness.runner.clone()),
    )
    .expect("updater");
    let err = rpm.install(package).expect_err("wrong kind");
    assert!(
        matches!(
            err,
            Error::InvalidPayload {
                expected: PayloadKind::Rpm
            }
        ),
        "{err}"
    );
    assert_eq!(harness.runner.calls(), Vec::new());
}

#[test]
fn the_updater_and_its_futures_can_cross_threads() {
    fn assert_send<T: Send>(_: &T) {}
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Updater>();
    let harness = Harness::new();
    let updater = harness.updater(BundleKind::Deb);
    let update = Update {
        version: SIGNED_VERSION,
        notes: None,
        pub_date: None,
        key: String::new(),
        url: harness.server.url(PAYLOAD_PATH),
        signature: String::new(),
    };
    assert_send(&updater.check());
    assert_send(&updater.download(&update, |_| {}));
}
