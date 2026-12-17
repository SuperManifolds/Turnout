//! The bundle type an installer patched into this binary.
//!
//! Packagers replace the marker below with an equal-length token naming the
//! bundle: `tauri bundle` does it for NSIS and MSI, and
//! `.github/scripts/patch_bundle_kind.py` for deb, rpm and `AppImage`. macOS app
//! bundles keep the unpatched marker.

/// The patched marker. Its spelling and length match tauri-utils, so `tauri
/// bundle` patches this binary the way it patches a Tauri one. `mut` and
/// `#[used]` keep the compiler from folding or dropping the string.
#[used]
static mut __TAURI_BUNDLE_TYPE: &str = "__TAURI_BUNDLE_TYPE_VAR_UNK";

/// How this copy of Turnout was installed, which picks the `latest.json` key and
/// the install method for an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleKind {
    App,
    Nsis,
    Msi,
    AppImage,
    Deb,
    Rpm,
}

impl BundleKind {
    /// The suffix of this bundle's `latest.json` platform key.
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

/// The bundle kind the marker names. An unpatched marker means a macOS app
/// bundle on macOS and an unknown install elsewhere.
#[must_use]
pub fn bundle_kind() -> Option<BundleKind> {
    // SAFETY: nothing writes the static while the program runs. The volatile read
    // makes the compiler load the bytes the packager patched.
    let marker = unsafe { std::ptr::read_volatile(&raw const __TAURI_BUNDLE_TYPE) };
    kind_for_marker(marker)
}

fn kind_for_marker(marker: &str) -> Option<BundleKind> {
    match marker {
        "__TAURI_BUNDLE_TYPE_VAR_DEB" => Some(BundleKind::Deb),
        "__TAURI_BUNDLE_TYPE_VAR_RPM" => Some(BundleKind::Rpm),
        "__TAURI_BUNDLE_TYPE_VAR_APP" => Some(BundleKind::AppImage),
        "__TAURI_BUNDLE_TYPE_VAR_MSI" => Some(BundleKind::Msi),
        "__TAURI_BUNDLE_TYPE_VAR_NSS" => Some(BundleKind::Nsis),
        _ if cfg!(target_os = "macos") => Some(BundleKind::App),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patched_markers_name_their_bundle() {
        assert_eq!(
            kind_for_marker("__TAURI_BUNDLE_TYPE_VAR_DEB"),
            Some(BundleKind::Deb)
        );
        assert_eq!(
            kind_for_marker("__TAURI_BUNDLE_TYPE_VAR_RPM"),
            Some(BundleKind::Rpm)
        );
        assert_eq!(
            kind_for_marker("__TAURI_BUNDLE_TYPE_VAR_APP"),
            Some(BundleKind::AppImage)
        );
        assert_eq!(
            kind_for_marker("__TAURI_BUNDLE_TYPE_VAR_MSI"),
            Some(BundleKind::Msi)
        );
        assert_eq!(
            kind_for_marker("__TAURI_BUNDLE_TYPE_VAR_NSS"),
            Some(BundleKind::Nsis)
        );
    }

    #[test]
    fn unpatched_marker_is_an_app_bundle_only_on_macos() {
        let expected = cfg!(target_os = "macos").then_some(BundleKind::App);
        assert_eq!(bundle_kind(), expected);
    }
}
