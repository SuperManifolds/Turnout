// Copied from tauri-plugin-updater 2.14.1 (src/updater.rs), adapted to read the update
// from a file and to start processes through `CommandRunner`:
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! macOS `.app.tar.gz`. Compiled on every Unix so the tests run on each lane; only the
//! atomic swap is macOS-specific, and elsewhere the install falls back to two renames.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;

use super::CommandRunner;
use crate::error::{Error, Result};
use crate::payload::PayloadKind;

const OSASCRIPT: &str = "/usr/bin/osascript";
const TOUCH: &str = "touch";
/// What `osascript` prints when the user cancels the administrator prompt.
const USER_CANCELED: &str = "(-128)";
const BUNDLE_MODE: u32 = 0o755;
const MACH_O_64_LE: &[u8] = b"\xcf\xfa\xed\xfe";
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;

/// Swaps the new bundle into `target`: extract into a temp dir on the app's volume, then
/// exchange the two, asking for administrator rights when the app's folder is not
/// writable. The caller restarts the app afterwards.
pub(super) fn install(runner: &dyn CommandRunner, target: &Path, package: &Path) -> Result<()> {
    // The app is moved with renames, which only work within one file system, so the temp
    // dirs go on the app's volume: in the system temp dir when it is there, and next to
    // the app otherwise. The renames act on the install path itself, so a symlink there
    // is not followed.
    let app_dev = std::fs::symlink_metadata(target)?.dev();
    let tmp_root = [
        Some(std::env::temp_dir()),
        target.parent().map(Path::to_path_buf),
    ]
    .into_iter()
    .flatten()
    .find(|dir| dir.metadata().is_ok_and(|m| m.dev() == app_dev))
    .ok_or(Error::TempDirNotOnSameVolume)?;

    let tmp_backup_dir = tempfile::Builder::new()
        .prefix("turnout_current_app")
        .tempdir_in(&tmp_root)?;
    let tmp_extract_dir = tempfile::Builder::new()
        .prefix("turnout_updated_app")
        .tempdir_in(&tmp_root)?;

    extract(package, tmp_extract_dir.path())?;
    check_architecture(&tmp_extract_dir.path().join("Contents/MacOS/turnout-tauri"))?;

    // The temp dir becomes the installed bundle's root, and tempfile creates it with mode
    // 0700, which would stop every other user of the machine from launching the app.
    std::fs::set_permissions(
        tmp_extract_dir.path(),
        std::fs::Permissions::from_mode(BUNDLE_MODE),
    )?;

    // Exchange the current app and the new one in one step where the file system can, so
    // the install path is never empty; the previous app then sits in the extraction temp
    // dir, which is removed on drop. Where the swap is not supported, fall back to two
    // renames with a restore on failure. Anything but a permission error, which needs the
    // privileged install instead, gets the fallback.
    let backup = tmp_backup_dir.path().join("current_app");
    let moved = match swap_bundle(target, tmp_extract_dir.path()) {
        Err(err) if err.kind() != io::ErrorKind::PermissionDenied => {
            replace_bundle(target, tmp_extract_dir.path(), &backup)
        }
        other => other,
    };
    match moved {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            privileged_install(runner, target, tmp_extract_dir.path(), &backup)
                .map_err(|err| restore_or_report(target, tmp_backup_dir, &backup, err))?;
        }
        Err(err) => {
            return Err(restore_or_report(
                target,
                tmp_backup_dir,
                &backup,
                err.into(),
            ));
        }
    }

    // Refreshes the bundle's metadata for Launch Services.
    let _ = runner.run(OsStr::new(TOUCH), &[target.as_os_str().to_owned()]);
    Ok(())
}

/// Each release archive contains a thin Mach-O executable for one CPU.
fn check_architecture(executable: &Path) -> Result<()> {
    let cpu = match std::env::consts::ARCH {
        "x86_64" => CPU_TYPE_X86_64,
        "aarch64" => CPU_TYPE_ARM64,
        _ => return Err(Error::UnsupportedPlatform),
    };
    let mut header = [0; 8];
    File::open(executable)?.read_exact(&mut header)?;
    if !header.starts_with(MACH_O_64_LE) || header[4..] != cpu.to_le_bytes() {
        return Err(Error::WrongArchitecture);
    }
    Ok(())
}

/// Extracts the archive into `dir`, dropping the first path component (the bundle name
/// inside the archive does not matter).
fn extract(package: &Path, dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(package)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let relative: PathBuf = entry.path()?.components().skip(1).collect();
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(Error::InvalidPayload {
                expected: PayloadKind::AppTarGz,
            });
        }
        let destination = dir.join(&relative);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry.unpack(&destination)?;
    }
    Ok(())
}

/// Runs the swap with administrator rights through an `AppleScript` prompt.
fn privileged_install(
    runner: &dyn CommandRunner,
    target: &Path,
    staged: &Path,
    backup: &Path,
) -> Result<()> {
    let script = privileged_install_script(target, staged, backup);
    let output = runner.run(
        OsStr::new(OSASCRIPT),
        &[OsString::from("-e"), OsString::from(script)],
    )?;
    if output.success() {
        return Ok(());
    }
    if output.stderr.contains(USER_CANCELED) {
        return Err(Error::AuthorizationCancelled);
    }
    Err(Error::Io(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "failed to move the new app into place: {}",
            output.stderr.trim()
        ),
    )))
}

/// The `AppleScript` the privileged install runs.
fn privileged_install_script(target: &Path, staged: &Path, backup: &Path) -> String {
    format!(
        "do shell script {} with administrator privileges",
        applescript_string(&privileged_install_command(target, staged, backup))
    )
}

/// After a failed install, keeps the previous app if it did not make it back to `target`
/// and turns the failure into the error to report.
fn restore_or_report(
    target: &Path,
    backup_dir: tempfile::TempDir,
    backup: &Path,
    err: Error,
) -> Error {
    match keep_backup_if_not_restored(target, backup_dir, backup, std::env::home_dir().as_deref()) {
        Some(kept) => Error::PreviousAppNotRestored(kept),
        None => err,
    }
}

/// Exchanges `target` and `staged` atomically, so there is no instant at which `target`
/// does not exist. APFS supports the swap; other file systems return an error, and the
/// caller falls back to [`replace_bundle`].
#[cfg(target_os = "macos")]
fn swap_bundle(target: &Path, staged: &Path) -> io::Result<()> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;

    /// `RENAME_SWAP` from `<stdio.h>`.
    const RENAME_SWAP: c_uint = 0x2;
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }

    let from = CString::new(staged.as_os_str().as_bytes())?;
    let to = CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: both pointers are valid NUL-terminated strings that outlive the call, and
    // `renamex_np` only reads them.
    let result = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_SWAP) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Outside macOS there is no swap, so the install always moves the bundles.
#[cfg(not(target_os = "macos"))]
fn swap_bundle(_target: &Path, _staged: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Moves `staged` into `target`, keeping what was at `target` in `backup` until the move
/// has succeeded. If the second rename fails, the first is undone so `target` is left as
/// it was. Both renames must be within one file system.
fn replace_bundle(target: &Path, staged: &Path, backup: &Path) -> io::Result<()> {
    std::fs::rename(target, backup)?;
    if let Err(err) = std::fs::rename(staged, target) {
        // Best effort: the error worth reporting is the one from the failed move.
        let _ = std::fs::rename(backup, target);
        return Err(err);
    }
    Ok(())
}

/// Exchanges the two paths it is given like [`swap_bundle`], for the privileged install:
/// the shell has no command for the swap, but `osascript` running this JavaScript for
/// Automation can call `renamex_np` (`2` is `RENAME_SWAP`), and ships with every macOS.
/// It prints `swapped` or `failed`, so the caller can tell a swap that did not happen
/// from an `osascript` failure that leaves unknown whether it did.
const SWAP_BUNDLE_JXA: &str = r#"function run(argv) {
  ObjC.import("stdio");
  return $.renamex_np(argv[0], argv[1], 2) === 0 ? "swapped" : "failed";
}"#;

/// The shell command the privileged install runs: the same swap as [`swap_bundle`], and
/// where the file system cannot swap, the same moves as [`replace_bundle`], deleting the
/// previous app only once the new one is in place. The moves only run once the swap is
/// known not to have happened, since after a swap they would put the previous app back.
fn privileged_install_command(target: &Path, staged: &Path, backup: &Path) -> String {
    let swap = sh_quote(Path::new(SWAP_BUNDLE_JXA));
    let target = sh_quote(target);
    let staged = sh_quote(staged);
    let backup = sh_quote(backup);
    format!(
        "case \"$({OSASCRIPT} -l JavaScript -e {swap} {staged} {target} 2>/dev/null)\" in swapped) rm -rf {staged};; failed) mv -f {target} {backup} && {{ mv -f {staged} {target} || {{ mv -f {backup} {target}; exit 1; }}; }} && rm -rf {backup};; *) exit 1;; esac"
    )
}

/// Quotes `path` as a single `sh` word, whatever characters it holds.
fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// Quotes `s` as an `AppleScript` string literal.
fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\""))
}

/// After a failed install, returns where the previous app is if it never made it back to
/// `target`. `backup` is then the only copy left, and usually sits in the system temp dir,
/// which macOS empties on its own, so it is moved next to `target`, or to `fallback_dir`
/// (the home folder) when that is not writable, as `<name> (previous version).app`. If
/// neither works, `backup_dir` is kept rather than deleted on drop as it otherwise is.
fn keep_backup_if_not_restored(
    target: &Path,
    backup_dir: tempfile::TempDir,
    backup: &Path,
    fallback_dir: Option<&Path>,
) -> Option<PathBuf> {
    if std::fs::symlink_metadata(target).is_ok() || std::fs::symlink_metadata(backup).is_err() {
        return None;
    }

    let mut name = target.file_stem().unwrap_or_default().to_os_string();
    name.push(" (previous version)");
    if let Some(extension) = target.extension() {
        name.push(".");
        name.push(extension);
    }
    let kept = [target.parent(), fallback_dir]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(&name))
        // `rename` replaces an empty directory, so never move onto anything already there
        .filter(|kept| std::fs::symlink_metadata(kept).is_err())
        .find(|kept| std::fs::rename(backup, kept).is_ok());

    if let Some(kept) = kept {
        return Some(kept);
    }
    let _ = backup_dir.keep();
    Some(backup.to_path_buf())
}

#[cfg(test)]
mod tests;
