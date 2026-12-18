// Ported from tauri-plugin-updater 2.14.1 (src/updater.rs):
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::path::Path;

use super::*;
use crate::install::CommandOutput;
use crate::target::BundleKind;
use crate::test_support::{FakeRunner, fixture_name, fixtures_dir};

fn bundle_with(dir: &Path, name: &str, version: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir(&path).expect("mkdir");
    std::fs::write(path.join("version"), version).expect("write");
    path
}

fn read_version(bundle: &Path) -> String {
    std::fs::read_to_string(bundle.join("version")).expect("read version")
}

#[test]
fn installs_the_fixture_bundle_over_the_current_app() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("Turnout.app");
    std::fs::create_dir_all(target.join("Contents/MacOS")).expect("mkdir");
    std::fs::write(target.join("Contents/MacOS/turnout-tauri"), "old").expect("write");
    std::fs::write(target.join("Contents/stale-file"), "old").expect("write");
    let runner = FakeRunner::exiting(0);

    let fixture = fixture_name(BundleKind::App);
    install(&runner, &target, &fixtures_dir().join(fixture)).expect("installs");

    assert_eq!(
        std::fs::read_to_string(target.join("Contents/Resources/version.txt")).expect("read"),
        "1.2.3\n"
    );
    assert_eq!(
        &std::fs::read(target.join("Contents/MacOS/turnout-tauri")).expect("read")[..4],
        b"\xcf\xfa\xed\xfe"
    );
    assert!(
        !target.join("Contents/stale-file").exists(),
        "the old bundle is gone"
    );
    let mode = std::fs::metadata(&target)
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, BUNDLE_MODE);
    let exe_mode = std::fs::metadata(target.join("Contents/MacOS/turnout-tauri"))
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(exe_mode & 0o111, 0o111, "the executable stays executable");
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].program, OsString::from(TOUCH));
    assert_eq!(calls[0].args, vec![target.into_os_string()]);
}

#[test]
fn a_corrupt_archive_leaves_the_current_app_alone() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "Turnout.app", "old");
    let package = dir.path().join("broken.app.tar.gz");
    std::fs::write(&package, b"\x1f\x8b\x08 not really gzip").expect("write");

    assert!(install(&FakeRunner::exiting(0), &target, &package).is_err());
    assert_eq!(read_version(&target), "old");
}

#[test]
fn an_archive_escaping_the_bundle_is_rejected() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "Turnout.app", "old");
    let package = dir.path().join("evil.app.tar.gz");
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let body = b"pwned";
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o644);
    // `append_data` refuses `..`, so the name goes into the header directly.
    header.as_old_mut().name[..21].copy_from_slice(b"Turnout.app/../escape");
    header.set_cksum();
    builder.append(&header, &body[..]).expect("append");
    let bytes = builder.into_inner().expect("tar").finish().expect("gzip");
    std::fs::write(&package, bytes).expect("write");

    let err = install(&FakeRunner::exiting(0), &target, &package).expect_err("rejected");
    assert!(matches!(err, Error::InvalidPayload { .. }), "{err}");
    assert_eq!(read_version(&target), "old");
}

#[test]
fn replace_bundle_moves_the_staged_bundle_into_place() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "App.app", "old");
    let staged = bundle_with(dir.path(), "staged", "new");
    let backup = dir.path().join("backup");

    replace_bundle(&target, &staged, &backup).expect("moves");

    assert_eq!(read_version(&target), "new");
    assert_eq!(read_version(&backup), "old");
    assert!(!staged.exists());
}

#[test]
fn replace_bundle_restores_the_current_bundle_when_the_move_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "App.app", "old");
    let backup = dir.path().join("backup");
    let missing = dir.path().join("missing");

    let err = replace_bundle(&target, &missing, &backup).expect_err("fails");

    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert_eq!(read_version(&target), "old");
    assert!(!backup.exists());
}

/// macOS temp dirs are on APFS, where the swap must work: the install would otherwise
/// always fall back to two renames.
#[test]
#[cfg(target_os = "macos")]
fn swap_bundle_exchanges_the_two_bundles_in_place() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "App.app", "old");
    let staged = bundle_with(dir.path(), "staged", "new");

    swap_bundle(&target, &staged).expect("swaps");

    assert_eq!(read_version(&target), "new");
    assert_eq!(read_version(&staged), "old");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn swap_bundle_is_unsupported_outside_macos() {
    let dir = tempfile::tempdir().expect("temp dir");
    let err = swap_bundle(&dir.path().join("a"), &dir.path().join("b")).expect_err("no swap");
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
}

/// A directory whose name `sh` and `AppleScript` would both misread unquoted.
fn hostile_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("it's \"a\" \\ $(touch pwned) `dir`\n")
        .tempdir()
        .expect("temp dir")
}

fn stage_privileged_install(dir: &Path) -> String {
    bundle_with(dir, "Bob's \"App\".app", "old");
    bundle_with(dir, "staged", "new");
    privileged_install_command(
        &dir.join("Bob's \"App\".app"),
        &dir.join("staged"),
        &dir.join("backup"),
    )
}

fn assert_privileged_install_command_moved(dir: &Path) {
    assert_eq!(read_version(&dir.join("Bob's \"App\".app")), "new");
    assert!(!dir.join("staged").exists());
    assert!(!dir.join("backup").exists());
    assert!(!dir.join("pwned").exists());
}

/// Outside macOS `osascript` is missing, so the command takes the `mv` branch: the moves
/// are what this checks there.
#[test]
fn privileged_install_command_quotes_every_path() {
    let dir = hostile_dir();
    let command = stage_privileged_install(dir.path());

    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(&command)
        .current_dir(dir.path())
        .status()
        .expect("sh runs");

    if cfg!(target_os = "macos") {
        assert!(status.success());
        assert_privileged_install_command_moved(dir.path());
    } else {
        // `osascript` prints nothing, so the `*)` branch exits 1 and moves nothing.
        assert!(!status.success());
        assert_eq!(read_version(&dir.path().join("Bob's \"App\".app")), "old");
        assert!(!dir.path().join("pwned").exists());
    }
}

/// The script the install hands to `osascript`, without `with administrator privileges`
/// so it runs without a prompt.
#[test]
#[cfg(target_os = "macos")]
fn privileged_install_script_quotes_every_path() {
    let dir = hostile_dir();
    let command = stage_privileged_install(dir.path());

    let output = std::process::Command::new(OSASCRIPT)
        .arg("-e")
        .arg(format!("do shell script {}", applescript_string(&command)))
        .current_dir(dir.path())
        .output()
        .expect("osascript runs");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_privileged_install_command_moved(dir.path());
}

/// On APFS the privileged install swaps and never touches the backup, so a backup path
/// in a missing directory must not matter.
#[test]
#[cfg(target_os = "macos")]
fn privileged_install_command_swaps_the_bundles() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "App.app", "old");
    let staged = bundle_with(dir.path(), "staged", "new");
    let backup = dir.path().join("missing").join("backup");

    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(privileged_install_command(&target, &staged, &backup))
        .status()
        .expect("sh runs");

    assert!(status.success());
    assert_eq!(read_version(&target), "new");
    assert!(!staged.exists());
}

#[test]
fn privileged_install_asks_osascript_for_administrator_privileges() {
    let runner = FakeRunner::exiting(0);
    let target = Path::new("/Applications/Turnout.app");
    let staged = Path::new("/tmp/turnout_updated_app");
    let backup = Path::new("/tmp/turnout_current_app/current_app");

    privileged_install(&runner, target, staged, backup).expect("runs");

    let calls = runner.calls();
    assert_eq!(calls[0].program, OsString::from(OSASCRIPT));
    assert_eq!(calls[0].args[0], OsString::from("-e"));
    let script = calls[0].args[1].to_string_lossy().into_owned();
    assert_eq!(script, privileged_install_script(target, staged, backup));
    assert!(script.starts_with("do shell script \""));
    assert!(script.ends_with("\" with administrator privileges"));
}

#[test]
fn a_cancelled_administrator_prompt_is_reported_as_cancelled() {
    let cancelled = FakeRunner::with_output(CommandOutput {
        code: Some(1),
        stderr: "0:63: execution error: User canceled. (-128)\n".to_owned(),
    });
    let err = privileged_install(
        &cancelled,
        Path::new("/a.app"),
        Path::new("/b"),
        Path::new("/c"),
    )
    .expect_err("cancelled");
    assert!(matches!(err, Error::AuthorizationCancelled), "{err}");

    let failed = FakeRunner::with_output(CommandOutput {
        code: Some(1),
        stderr: "mv: rename failed\n".to_owned(),
    });
    let err = privileged_install(
        &failed,
        Path::new("/a.app"),
        Path::new("/b"),
        Path::new("/c"),
    )
    .expect_err("failed");
    assert!(
        matches!(err, Error::Io(ref io) if io.kind() == io::ErrorKind::PermissionDenied),
        "{err}"
    );
}

#[test]
fn keeps_the_backup_when_the_previous_app_was_not_restored() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("App.app");
    let backup_dir = tempfile::tempdir_in(dir.path()).expect("temp dir");
    let backup_dir_path = backup_dir.path().to_path_buf();
    let backup = bundle_with(&backup_dir_path, "current_app", "old");

    let kept = keep_backup_if_not_restored(&target, backup_dir, &backup, None);

    let expected = dir.path().join("App (previous version).app");
    assert_eq!(kept.as_deref(), Some(expected.as_path()));
    assert_eq!(read_version(&expected), "old");
    assert!(!backup_dir_path.exists());
}

#[test]
fn moves_the_backup_to_the_fallback_dir_when_it_cannot_go_next_to_the_app() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("App.app");
    std::fs::write(dir.path().join("App (previous version).app"), "other").expect("write");
    let backup_dir = tempfile::tempdir_in(dir.path()).expect("temp dir");
    let backup = bundle_with(backup_dir.path(), "current_app", "old");
    let fallback = tempfile::tempdir_in(dir.path()).expect("temp dir");

    let kept = keep_backup_if_not_restored(&target, backup_dir, &backup, Some(fallback.path()));

    let expected = fallback.path().join("App (previous version).app");
    assert_eq!(kept.as_deref(), Some(expected.as_path()));
    assert_eq!(read_version(&expected), "old");
}

#[test]
fn keeps_the_backup_in_place_when_it_cannot_be_moved() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("App.app");
    // A file where the backup would go next to the app, which must not be replaced.
    std::fs::write(dir.path().join("App (previous version).app"), "other").expect("write");
    let backup_dir = tempfile::tempdir_in(dir.path()).expect("temp dir");
    let backup = bundle_with(backup_dir.path(), "current_app", "old");
    let missing = dir.path().join("missing");

    let kept = keep_backup_if_not_restored(&target, backup_dir, &backup, Some(&missing));

    assert_eq!(kept.as_deref(), Some(backup.as_path()));
    assert_eq!(read_version(&backup), "old");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("App (previous version).app")).expect("read"),
        "other"
    );
    // The kept dir is not cleaned up on drop, so the test removes it.
    std::fs::remove_dir_all(backup.parent().expect("parent")).expect("cleanup");
}

#[test]
fn drops_the_backup_when_the_previous_app_is_in_place() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = bundle_with(dir.path(), "App.app", "old");
    let backup_dir = tempfile::tempdir_in(dir.path()).expect("temp dir");
    let backup_dir_path = backup_dir.path().to_path_buf();
    let backup = bundle_with(&backup_dir_path, "current_app", "old");

    assert!(keep_backup_if_not_restored(&target, backup_dir, &backup, None).is_none());
    assert!(!backup_dir_path.exists());
}
