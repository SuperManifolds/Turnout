use std::path::PathBuf;
use std::time::Duration;

use reqwest::Url;
use semver::Version;

use crate::error::Result;
use crate::verify::TrustedKey;

/// The static manifest every Turnout release publishes, the same endpoint the Tauri
/// builds use.
pub const TURNOUT_ENDPOINT: &str =
    "https://github.com/SuperManifolds/Turnout/releases/latest/download/latest.json";

/// The release signing key in the `tauri.conf.json` format: base64 of the whole minisign
/// `.pub` file (key id `9E7D6226D0F6808`). Every Turnout release since v0.1.0 is signed with it.
pub const TURNOUT_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlFN0Q2MjI2RDBGNjgwOApSV1FJYUE5dEl0Ym5DVWQ5S3UzN1JYVTczSXlsTlVEKzFUaElVemJpODh1S1B3VEN5bjV3ZC96ZAo=";

/// Where users download a release by hand when the app can't update itself.
pub const RELEASES_PAGE: &str = "https://github.com/SuperManifolds/Turnout/releases/latest";

/// Largest artifact the updater downloads. Turnout's biggest bundle is well under this.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 << 20;
/// Largest manifest the updater reads. A real one is about 9 KB.
pub const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_mins(1);

/// Settings for an [`crate::Updater`]. [`UpdaterConfig::turnout`] gives the production values.
pub struct UpdaterConfig {
    pub endpoint: Url,
    pub key: TrustedKey,
    /// The running app's version, `env!("CARGO_PKG_VERSION")` of the app crate.
    pub current_version: Version,
    /// Reject signatures whose trusted comment has no `version:` field.
    pub require_signed_version: bool,
    pub max_download_bytes: u64,
    pub connect_timeout: Duration,
    /// Longest wait for the next bytes of a response.
    pub read_timeout: Duration,
    /// Parent of the per-download temp dirs.
    pub download_root: PathBuf,
    /// Allows `http://` URLs on a loopback host, for tests against
    /// `test_support::FakeServer`. Only the `test-support` feature can set it.
    pub(crate) allow_http_loopback: bool,
}

impl UpdaterConfig {
    /// Production settings: Turnout's endpoint and key, every signature must carry the
    /// version it was signed for, and downloads go under the system temp dir.
    pub fn turnout(current_version: &str) -> Result<Self> {
        Ok(Self {
            endpoint: Url::parse(TURNOUT_ENDPOINT)
                .map_err(|_| crate::Error::UnsupportedPlatform)?,
            key: TrustedKey::from_tauri_base64(TURNOUT_PUBKEY)?,
            current_version: Version::parse(current_version.trim_start_matches('v'))?,
            require_signed_version: true,
            max_download_bytes: MAX_DOWNLOAD_BYTES,
            connect_timeout: CONNECT_TIMEOUT,
            read_timeout: READ_TIMEOUT,
            download_root: std::env::temp_dir(),
            allow_http_loopback: false,
        })
    }

    /// Allows `http://` URLs on a loopback host, for tests against
    /// [`crate::test_support::FakeServer`]. Other hosts still need https.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_http_loopback(mut self, allow: bool) -> Self {
        self.allow_http_loopback = allow;
        self
    }

    pub(crate) fn allows_http_loopback(&self) -> bool {
        self.allow_http_loopback
    }
}
