// Portions copied from tauri-utils 2.10.2 (src/platform.rs) and tauri-plugin-updater
// 2.14.1 (src/updater.rs):
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::target::BundleKind;

/// The bundle type marker, the same 27-byte token tauri-utils uses. The packager finds
/// it in the built binary and overwrites it in place with the token for the package it
/// builds (`..._DEB`, `_RPM`, `_APP` for `AppImage`, `_MSI`, `_NSS` for NSIS), before
/// signing. It must appear exactly once in the binary, so the unpatched token is written
/// nowhere else. `mut` and the volatile read keep the compiler from folding the value.
#[used]
static mut BUNDLE_MARKER: &str = "__TAURI_BUNDLE_TYPE_VAR_UNK";

/// Why an install can't update itself, for [`Error::ManualUpdate`].
const NO_APPIMAGE_ENV: &str = "the AppImage was started without $APPIMAGE, as an extracted copy";
const NOT_IN_APP_BUNDLE: &str = "it is not running from a Turnout.app bundle";
const TRANSLOCATED: &str =
    "macOS is running it from a temporary read-only location; move Turnout to Applications first";
const APP_TRANSLOCATION_DIR: &str = "/AppTranslocation/";

/// The kind of package this binary was installed from, read from the patched marker.
/// macOS app bundles are never patched and are always [`BundleKind::App`]. Anywhere else
/// an unpatched marker is an error: guessing could install the wrong package type.
pub fn detect_bundle_kind() -> Result<BundleKind> {
    // SAFETY: the static is never written by Rust code, only patched on disk before the
    // binary runs. Reading the fat pointer through a raw pointer creates no reference.
    let marker: &str = unsafe { std::ptr::read_volatile(&raw const BUNDLE_MARKER) };
    bundle_kind_from_marker(marker, cfg!(target_os = "macos"))
}

/// Maps a marker token to a bundle kind, as `tauri_utils::platform::bundle_type` does,
/// except that an unknown token outside macOS is an error.
pub(crate) fn bundle_kind_from_marker(marker: &str, is_macos: bool) -> Result<BundleKind> {
    if is_macos {
        return Ok(BundleKind::App);
    }
    match marker {
        "__TAURI_BUNDLE_TYPE_VAR_DEB" => Ok(BundleKind::Deb),
        "__TAURI_BUNDLE_TYPE_VAR_RPM" => Ok(BundleKind::Rpm),
        "__TAURI_BUNDLE_TYPE_VAR_APP" => Ok(BundleKind::AppImage),
        "__TAURI_BUNDLE_TYPE_VAR_MSI" => Ok(BundleKind::Msi),
        "__TAURI_BUNDLE_TYPE_VAR_NSS" => Ok(BundleKind::Nsis),
        _ => Err(Error::UnpatchedBundleMarker),
    }
}

/// Where an update gets installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallPath {
    /// The `.app` bundle, the `AppImage` file, or the running executable for the
    /// installer-based kinds.
    Path(PathBuf),
    /// This install can't replace itself; the reason goes into [`Error::ManualUpdate`].
    Manual(&'static str),
}

/// What the installer needs to know about the running app. Capture it once at startup,
/// before any install: after a deb or rpm upgrade the running executable's path points
/// at a deleted file.
#[derive(Clone, Debug)]
pub struct InstallContext {
    pub bundle: BundleKind,
    pub install_path: InstallPath,
    /// What to pass to the restart after a successful install: `$APPIMAGE` for an
    /// `AppImage`, the executable for deb and rpm, `None` where the default restart is right.
    pub relaunch_path: Option<PathBuf>,
    /// The app's arguments after the program name, passed on to the Windows installers.
    pub launch_args: Vec<OsString>,
}

impl InstallContext {
    /// Reads the bundle marker, the executable path, `$APPIMAGE` and the arguments.
    pub fn detect() -> Result<Self> {
        let bundle = detect_bundle_kind()?;
        let exe = std::env::current_exe()?;
        let args = std::env::args_os().skip(1).collect();
        Ok(Self::from_parts(
            bundle,
            exe,
            std::env::var_os("APPIMAGE"),
            args,
        ))
    }

    /// Builds the context from already-read process facts.
    #[must_use]
    pub fn from_parts(
        bundle: BundleKind,
        exe: PathBuf,
        appimage: Option<OsString>,
        launch_args: Vec<OsString>,
    ) -> Self {
        let (install_path, relaunch_path) = match bundle {
            BundleKind::App => (app_bundle_path(&exe), None),
            BundleKind::AppImage => match appimage.filter(|path| !path.is_empty()) {
                Some(path) => {
                    let path = PathBuf::from(path);
                    (InstallPath::Path(path.clone()), Some(path))
                }
                None => (InstallPath::Manual(NO_APPIMAGE_ENV), None),
            },
            BundleKind::Deb | BundleKind::Rpm => (InstallPath::Path(exe.clone()), Some(exe)),
            BundleKind::Nsis | BundleKind::Msi => (InstallPath::Path(exe), None),
        };
        Self {
            bundle,
            install_path,
            relaunch_path,
            launch_args,
        }
    }

    /// The install path, or [`Error::ManualUpdate`] when this install can't update itself.
    pub fn require_install_path(&self) -> Result<&Path> {
        match &self.install_path {
            InstallPath::Path(path) => Ok(path),
            InstallPath::Manual(reason) => Err(Error::ManualUpdate(reason)),
        }
    }
}

/// The `.app` directory holding `Contents/MacOS/<exe>`.
fn app_bundle_path(exe: &Path) -> InstallPath {
    let bundle = exe
        .parent()
        .filter(|dir| dir.ends_with("Contents/MacOS"))
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|bundle| bundle.extension().is_some_and(|ext| ext == "app"));
    match bundle {
        Some(bundle) if bundle.to_string_lossy().contains(APP_TRANSLOCATION_DIR) => {
            InstallPath::Manual(TRANSLOCATED)
        }
        Some(bundle) => InstallPath::Path(bundle.to_path_buf()),
        None => InstallPath::Manual(NOT_IN_APP_BUNDLE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_patched_marker() {
        let cases = [
            ("__TAURI_BUNDLE_TYPE_VAR_DEB", BundleKind::Deb),
            ("__TAURI_BUNDLE_TYPE_VAR_RPM", BundleKind::Rpm),
            ("__TAURI_BUNDLE_TYPE_VAR_APP", BundleKind::AppImage),
            ("__TAURI_BUNDLE_TYPE_VAR_MSI", BundleKind::Msi),
            ("__TAURI_BUNDLE_TYPE_VAR_NSS", BundleKind::Nsis),
        ];
        for (marker, kind) in cases {
            assert_eq!(bundle_kind_from_marker(marker, false).expect("known"), kind);
        }
    }

    #[test]
    fn an_unpatched_marker_is_an_error_never_a_guess() {
        for marker in [
            "__TAURI_BUNDLE_TYPE_VAR_UNK",
            "",
            "__TAURI_BUNDLE_TYPE_VAR_ZZZ",
        ] {
            assert!(matches!(
                bundle_kind_from_marker(marker, false),
                Err(Error::UnpatchedBundleMarker)
            ));
        }
    }

    #[test]
    fn macos_is_always_an_app_bundle() {
        assert_eq!(
            bundle_kind_from_marker("__TAURI_BUNDLE_TYPE_VAR_UNK", true).expect("app"),
            BundleKind::App
        );
    }

    /// A test binary is never patched, so detection matches the unpatched case.
    #[test]
    fn this_binary_has_the_unpatched_marker() {
        let detected = detect_bundle_kind();
        if cfg!(target_os = "macos") {
            assert_eq!(detected.expect("app"), BundleKind::App);
        } else {
            assert!(matches!(detected, Err(Error::UnpatchedBundleMarker)));
        }
    }

    #[test]
    fn appimage_without_appimage_env_needs_a_manual_update() {
        for appimage in [None, Some(OsString::new())] {
            let ctx = InstallContext::from_parts(
                BundleKind::AppImage,
                PathBuf::from("/tmp/.mount_TurnoXYZ/usr/bin/turnout-tauri"),
                appimage,
                Vec::new(),
            );
            assert_eq!(ctx.install_path, InstallPath::Manual(NO_APPIMAGE_ENV));
            assert!(matches!(
                ctx.require_install_path(),
                Err(Error::ManualUpdate(_))
            ));
            assert_eq!(ctx.relaunch_path, None);
        }
    }

    #[test]
    fn appimage_installs_over_and_relaunches_appimage_env() {
        let ctx = InstallContext::from_parts(
            BundleKind::AppImage,
            PathBuf::from("/tmp/.mount_TurnoXYZ/usr/bin/turnout-tauri"),
            Some(OsString::from("/home/sam/Applications/Turnout.AppImage")),
            Vec::new(),
        );
        let path = PathBuf::from("/home/sam/Applications/Turnout.AppImage");
        assert_eq!(ctx.install_path, InstallPath::Path(path.clone()));
        assert_eq!(ctx.relaunch_path, Some(path));
    }

    #[test]
    fn packages_relaunch_the_executable_captured_at_startup() {
        for bundle in [BundleKind::Deb, BundleKind::Rpm] {
            let exe = PathBuf::from("/usr/bin/turnout-tauri");
            let ctx = InstallContext::from_parts(bundle, exe.clone(), None, Vec::new());
            assert_eq!(ctx.relaunch_path, Some(exe));
        }
        for bundle in [BundleKind::Nsis, BundleKind::Msi] {
            let exe = PathBuf::from(r"C:\Users\sam\AppData\Local\Turnout\turnout-tauri.exe");
            let ctx = InstallContext::from_parts(bundle, exe, None, Vec::new());
            assert_eq!(ctx.relaunch_path, None);
        }
    }

    #[test]
    fn app_bundle_path_is_the_dot_app_directory() {
        let ctx = InstallContext::from_parts(
            BundleKind::App,
            PathBuf::from("/Applications/Turnout.app/Contents/MacOS/turnout-tauri"),
            None,
            Vec::new(),
        );
        assert_eq!(
            ctx.install_path,
            InstallPath::Path(PathBuf::from("/Applications/Turnout.app"))
        );
        assert_eq!(ctx.relaunch_path, None);
    }

    #[test]
    fn an_executable_outside_an_app_bundle_needs_a_manual_update() {
        for exe in [
            "/Users/sam/Turnout/target/debug/turnout-tauri",
            "/Contents/MacOS/turnout-tauri",
        ] {
            let ctx =
                InstallContext::from_parts(BundleKind::App, PathBuf::from(exe), None, Vec::new());
            assert_eq!(
                ctx.install_path,
                InstallPath::Manual(NOT_IN_APP_BUNDLE),
                "{exe}"
            );
        }
    }

    #[test]
    fn a_translocated_app_needs_a_manual_update() {
        let exe = "/private/var/folders/x1/abc/T/AppTranslocation/0A1B/d/Turnout.app/Contents/MacOS/turnout-tauri";
        let ctx = InstallContext::from_parts(BundleKind::App, PathBuf::from(exe), None, Vec::new());
        assert_eq!(ctx.install_path, InstallPath::Manual(TRANSLOCATED));
    }
}
