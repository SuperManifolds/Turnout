// Copied from tauri-plugin-updater 2.14.1 (src/updater.rs), adapted to copy the update
// from a file:
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Linux `AppImage`. Compiled on every Unix so the tests run on the macOS lane too.

use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const BACKUP_DIR_MODE: u32 = 0o700;
const BACKUP_NAME: &str = "current_app.AppImage";

/// Replaces the `AppImage` at `appimage` (`$APPIMAGE`) with `package`, keeping its file mode.
/// The current file is first moved aside into a temp dir on the same volume and moved back
/// if anything fails.
pub(super) fn install(appimage: &Path, package: &Path) -> Result<()> {
    let appimage_dev = appimage.metadata()?.dev();
    for location in tmp_dir_locations(appimage) {
        // A location that cannot be used moves on to the next one.
        let Ok(tmp_dir) = tempfile::Builder::new()
            .prefix("turnout_current_app")
            .tempdir_in(&location)
        else {
            continue;
        };
        let same_volume = tmp_dir
            .path()
            .metadata()
            .is_ok_and(|meta| meta.dev() == appimage_dev);
        if !same_volume {
            continue;
        }
        std::fs::set_permissions(
            tmp_dir.path(),
            std::fs::Permissions::from_mode(BACKUP_DIR_MODE),
        )?;

        let backup = tmp_dir.path().join(BACKUP_NAME);
        let permissions = std::fs::metadata(appimage)?.permissions();
        match std::fs::rename(appimage, &backup) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::CrossesDevices => continue,
            Err(err) => return Err(err.into()),
        }
        let written = std::fs::copy(package, appimage)
            .and_then(|_| std::fs::set_permissions(appimage, permissions));
        if let Err(err) = written {
            // Put the previous AppImage back before reporting the failure.
            std::fs::rename(&backup, appimage)?;
            return Err(err.into());
        }
        return Ok(());
    }
    Err(Error::TempDirNotOnSameVolume)
}

/// Directories to try, in order, for the backup: the system temp dir, the user cache dir
/// and the directory holding the `AppImage`.
fn tmp_dir_locations(appimage: &Path) -> Vec<PathBuf> {
    [
        Some(std::env::temp_dir()),
        cache_dir(),
        appimage.parent().map(Path::to_path_buf),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// `$XDG_CACHE_HOME`, else `$HOME/.cache`.
fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const INSTALLED: &[u8] = b"\x7fELF installed AppImage";
    const NEW: &[u8] = b"\x7fELF new AppImage";

    fn setup(mode: u32) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let appimage = dir.path().join("Turnout.AppImage");
        std::fs::write(&appimage, INSTALLED).expect("write");
        std::fs::set_permissions(&appimage, std::fs::Permissions::from_mode(mode)).expect("chmod");
        let package = dir.path().join("download.AppImage");
        std::fs::write(&package, NEW).expect("write");
        (dir, appimage, package)
    }

    #[test]
    fn writes_the_new_appimage_and_keeps_its_mode() {
        let (_dir, appimage, package) = setup(0o750);
        install(&appimage, &package).expect("installs");
        assert_eq!(std::fs::read(&appimage).expect("read"), NEW);
        let mode = std::fs::metadata(&appimage)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o750);
    }

    #[test]
    fn restores_the_current_appimage_when_the_copy_fails() {
        let (dir, appimage, _) = setup(0o755);
        let missing = dir.path().join("missing.AppImage");
        let err = install(&appimage, &missing).expect_err("no package");
        assert!(
            matches!(err, Error::Io(ref io) if io.kind() == io::ErrorKind::NotFound),
            "{err}"
        );
        assert_eq!(std::fs::read(&appimage).expect("read"), INSTALLED);
    }

    #[test]
    fn a_missing_appimage_fails_before_touching_anything() {
        let (dir, _, package) = setup(0o755);
        let err = install(&dir.path().join("gone.AppImage"), &package).expect_err("missing");
        assert!(matches!(err, Error::Io(_)), "{err}");
        assert_eq!(std::fs::read(&package).expect("read"), NEW);
    }
}
