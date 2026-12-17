use std::fmt;

use crate::target::BundleKind;

/// How many leading bytes [`PayloadKind::matches`] needs to see.
pub(crate) const SNIFF_LEN: usize = 16;

const GZIP_MAGIC: &[u8] = &[0x1F, 0x8B, 0x08];
const EXE_MAGIC: &[u8] = b"MZ";
const MSI_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ELF_MAGIC: &[u8] = &[0x7F, 0x45, 0x4C, 0x46];
const DEB_MAGIC: &[u8] = b"!<arch>\ndebian";
const RPM_MAGIC: &[u8] = &[0xED, 0xAB, 0xEE, 0xDB];

/// The file format each bundle type is updated from, told apart by its first bytes
/// (the magic numbers the `infer` crate checks for tauri-plugin-updater).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PayloadKind {
    /// `Turnout_<arch>.app.tar.gz`.
    AppTarGz,
    /// `Turnout_<arch>_setup.exe`.
    NsisExe,
    /// `Turnout_<arch>.msi`.
    Msi,
    /// `Turnout_<arch>.AppImage`.
    AppImage,
    /// `Turnout_<arch>.deb`.
    Deb,
    /// `Turnout_<arch>.rpm`.
    Rpm,
}

impl PayloadKind {
    #[must_use]
    pub fn for_bundle(bundle: BundleKind) -> Self {
        match bundle {
            BundleKind::App => Self::AppTarGz,
            BundleKind::Nsis => Self::NsisExe,
            BundleKind::Msi => Self::Msi,
            BundleKind::AppImage => Self::AppImage,
            BundleKind::Deb => Self::Deb,
            BundleKind::Rpm => Self::Rpm,
        }
    }

    fn magic(self) -> &'static [u8] {
        match self {
            Self::AppTarGz => GZIP_MAGIC,
            Self::NsisExe => EXE_MAGIC,
            Self::Msi => MSI_MAGIC,
            Self::AppImage => ELF_MAGIC,
            Self::Deb => DEB_MAGIC,
            Self::Rpm => RPM_MAGIC,
        }
    }

    /// Whether `head`, the first bytes of a file, start with this format's magic number.
    #[must_use]
    pub fn matches(self, head: &[u8]) -> bool {
        head.starts_with(self.magic())
    }

    /// File name of the downloaded payload. Windows installers keep the name
    /// tauri-plugin-updater gives them.
    pub(crate) fn file_name(self, version: &semver::Version) -> String {
        match self {
            Self::AppTarGz => format!("Turnout-{version}.app.tar.gz"),
            Self::NsisExe => format!("Turnout-{version}-installer.exe"),
            Self::Msi => format!("Turnout-{version}-installer.msi"),
            Self::AppImage => format!("Turnout-{version}.AppImage"),
            Self::Deb => format!("Turnout-{version}.deb"),
            Self::Rpm => format!("Turnout-{version}.rpm"),
        }
    }
}

impl fmt::Display for PayloadKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AppTarGz => "gzip-compressed app bundle",
            Self::NsisExe => "Windows installer (.exe)",
            Self::Msi => "Windows installer (.msi)",
            Self::AppImage => "AppImage",
            Self::Deb => "Debian package",
            Self::Rpm => "RPM package",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture;

    const ALL: [PayloadKind; 6] = [
        PayloadKind::AppTarGz,
        PayloadKind::NsisExe,
        PayloadKind::Msi,
        PayloadKind::AppImage,
        PayloadKind::Deb,
        PayloadKind::Rpm,
    ];

    #[test]
    fn each_fixture_matches_only_its_own_kind() {
        let fixtures = [
            ("Turnout.app.tar.gz", PayloadKind::AppTarGz),
            ("Turnout-setup.exe", PayloadKind::NsisExe),
            ("Turnout.msi", PayloadKind::Msi),
            ("Turnout.AppImage", PayloadKind::AppImage),
            ("Turnout.deb", PayloadKind::Deb),
            ("Turnout.rpm", PayloadKind::Rpm),
        ];
        for (name, expected) in fixtures {
            let bytes = fixture(name);
            let head = &bytes[..SNIFF_LEN];
            for kind in ALL {
                assert_eq!(kind.matches(head), kind == expected, "{name} as {kind:?}");
            }
        }
    }

    #[test]
    fn a_short_or_empty_head_matches_nothing() {
        for kind in ALL {
            assert!(!kind.matches(b""));
            assert!(!kind.matches(b"M"));
        }
    }

    #[test]
    fn windows_installers_keep_the_tauri_file_names() {
        let version = semver::Version::new(1, 2, 3);
        assert_eq!(
            PayloadKind::NsisExe.file_name(&version),
            "Turnout-1.2.3-installer.exe"
        );
        assert_eq!(
            PayloadKind::Msi.file_name(&version),
            "Turnout-1.2.3-installer.msi"
        );
    }
}
