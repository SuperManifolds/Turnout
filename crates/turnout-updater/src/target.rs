// Portions copied from tauri-plugin-updater 2.14.1 (src/updater.rs):
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

/// The kind of package the running app was installed from. Its name is the suffix of
/// the `latest.json` platform key, as in tauri-plugin-updater.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum BundleKind {
    /// macOS `.app` bundle (also what a DMG installs).
    App,
    /// Windows NSIS installer.
    Nsis,
    /// Windows MSI installer.
    Msi,
    /// Linux `AppImage`.
    AppImage,
    /// Debian package.
    Deb,
    /// RPM package.
    Rpm,
}

impl BundleKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::AppImage => "appimage",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
        }
    }
}

/// The platform an update is selected for: `{os}-{arch}` plus the bundle kind.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Target {
    pub os: &'static str,
    pub arch: &'static str,
    pub bundle: BundleKind,
}

impl Target {
    /// The target of this build, or `None` on an OS or architecture Turnout's manifest
    /// has no names for. The names are tauri-plugin-updater's.
    #[must_use]
    pub fn current(bundle: BundleKind) -> Option<Self> {
        Some(Self {
            os: current_os()?,
            arch: current_arch()?,
            bundle,
        })
    }

    /// The manifest keys to try, in order: `{os}-{arch}-{bundle}`, then `{os}-{arch}`.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        let base = format!("{}-{}", self.os, self.arch);
        vec![format!("{base}-{}", self.bundle.as_str()), base]
    }
}

fn current_os() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        Some("linux")
    } else if cfg!(target_os = "macos") {
        Some("darwin")
    } else if cfg!(target_os = "windows") {
        Some("windows")
    } else {
        None
    }
}

fn current_arch() -> Option<&'static str> {
    if cfg!(target_arch = "x86") {
        Some("i686")
    } else if cfg!(target_arch = "x86_64") {
        Some("x86_64")
    } else if cfg!(target_arch = "arm") {
        Some("armv7")
    } else if cfg!(target_arch = "aarch64") {
        Some("aarch64")
    } else if cfg!(target_arch = "riscv64") {
        Some("riscv64")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_try_the_bundle_key_then_the_bare_key() {
        let cases = [
            ("darwin", "aarch64", BundleKind::App, "darwin-aarch64-app"),
            ("darwin", "x86_64", BundleKind::App, "darwin-x86_64-app"),
            ("windows", "x86_64", BundleKind::Nsis, "windows-x86_64-nsis"),
            ("windows", "x86_64", BundleKind::Msi, "windows-x86_64-msi"),
            (
                "linux",
                "x86_64",
                BundleKind::AppImage,
                "linux-x86_64-appimage",
            ),
            ("linux", "aarch64", BundleKind::Deb, "linux-aarch64-deb"),
            ("linux", "aarch64", BundleKind::Rpm, "linux-aarch64-rpm"),
        ];
        for (os, arch, bundle, first) in cases {
            let target = Target { os, arch, bundle };
            assert_eq!(
                target.keys(),
                vec![first.to_owned(), format!("{os}-{arch}")]
            );
        }
    }

    #[test]
    fn current_target_uses_the_tauri_names() {
        let target = Target::current(BundleKind::Deb).expect("supported test platform");
        assert!(["linux", "darwin", "windows"].contains(&target.os));
        assert!(["i686", "x86_64", "armv7", "aarch64", "riscv64"].contains(&target.arch));
        if cfg!(target_os = "macos") {
            assert_eq!(target.os, "darwin");
        }
    }
}
