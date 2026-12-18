// Copied from tauri-plugin-updater 2.14.1 (src/updater.rs), adapted to copy the update
// from a file:
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Linux `AppImage`. Compiled on every Unix so the tests run on the macOS lane too.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::error::{Error, Result};

const ELF64_LE: &[u8] = b"\x7fELF\x02\x01";
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// Keep the launch path intact until the complete executable is ready on its volume.
pub(super) fn install(appimage: &Path, package: &Path) -> Result<()> {
    let permissions = appimage.metadata()?.permissions();
    let parent = appimage.parent().ok_or(Error::TempDirNotOnSameVolume)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(package)?, staged.as_file_mut())?;
    check_architecture(staged.as_file())?;
    staged.as_file().set_permissions(permissions)?;
    staged.as_file().sync_all()?;
    staged.persist(appimage).map_err(|err| err.error)?;
    #[cfg(target_os = "linux")]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn check_architecture(image: &File) -> Result<()> {
    let machine = match std::env::consts::ARCH {
        "x86_64" => EM_X86_64,
        "aarch64" => EM_AARCH64,
        _ => return Err(Error::UnsupportedPlatform),
    };
    // e_machine follows the 16-byte ELF identifier and two-byte e_type.
    let mut header = [0; 20];
    image.read_exact_at(&mut header, 0)?;
    if !header.starts_with(ELF64_LE) || header[18..] != machine.to_le_bytes() {
        return Err(Error::WrongArchitecture);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;

    use super::*;
    use crate::target::BundleKind;
    use crate::test_support::{fixture, fixture_name};

    const INSTALLED: &[u8] = b"\x7fELF installed AppImage";

    fn new_image() -> Vec<u8> {
        fixture(fixture_name(BundleKind::AppImage))
    }

    fn setup(mode: u32) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let appimage = dir.path().join("Turnout.AppImage");
        std::fs::write(&appimage, INSTALLED).expect("write");
        std::fs::set_permissions(&appimage, std::fs::Permissions::from_mode(mode)).expect("chmod");
        let package = dir.path().join("download.AppImage");
        std::fs::write(&package, new_image()).expect("write");
        (dir, appimage, package)
    }

    #[test]
    fn the_launch_path_remains_readable_until_the_copy_completes() {
        let (_dir, appimage, package) = setup(0o755);
        std::fs::copy(package, &appimage).expect("write");
        // Reading from the launch path makes a premature rename fail deterministically.
        let previous = std::fs::metadata(&appimage).expect("installed").ino();
        install(&appimage, &appimage).expect("copy completed before rename");
        assert_ne!(
            std::fs::metadata(&appimage).expect("updated").ino(),
            previous
        );
        assert_eq!(std::fs::read(appimage).expect("read"), new_image());
    }

    #[test]
    fn writes_the_new_appimage_and_keeps_its_mode() {
        let (_dir, appimage, package) = setup(0o750);
        install(&appimage, &package).expect("installs");
        assert_eq!(std::fs::read(&appimage).expect("read"), new_image());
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
        assert_eq!(std::fs::read(&package).expect("read"), new_image());
    }
}
