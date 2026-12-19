use std::path::PathBuf;
use std::time::Duration;

use reqwest::Url;
use semver::Version;

use crate::error::Result;
use crate::verify::TrustedKey;

/// Turnout 1.x reads its manifest from updates.sorlie.io. The GitHub latest.json
/// URL is baked into 0.8.x installs, so every release also publishes a GitHub
/// bridge release while those installs exist.
pub const TURNOUT_ENDPOINT: &str = "https://updates.sorlie.io/turnout/latest.json";

/// The release signing key in the `tauri.conf.json` format: base64 of the whole minisign
/// `.pub` file (key id `9E7D6226D0F6808`). Every Turnout release since v0.1.0 is signed with it.
pub const TURNOUT_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlFN0Q2MjI2RDBGNjgwOApSV1FJYUE5dEl0Ym5DVWQ5S3UzN1JYVTczSXlsTlVEKzFUaElVemJpODh1S1B3VEN5bjV3ZC96ZAo=";

/// Where users download a release by hand when the app can't update itself.
pub const RELEASES_PAGE: &str = "https://updates.sorlie.io/turnout/";

/// Largest artifact the updater downloads. Turnout's biggest bundle is well under this.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 << 20;
/// Largest manifest the updater reads. A real one is about 9 KB.
pub const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_mins(1);

/// Replaces the manifest URL in [`UpdaterConfig::with_env_overrides`]. A loopback
/// `http://` URL is allowed. Only `test-support` builds read it: the release pipeline's
/// forward-bridge test points an installed build at a loopback `latest.json`.
#[cfg(any(test, feature = "test-support"))]
pub const ENDPOINT_ENV: &str = "TURNOUT_TEST_UPDATER_ENDPOINT";
/// Replaces the release key in [`UpdaterConfig::with_env_overrides`], in the
/// `tauri.conf.json` format. Only `test-support` builds read it.
#[cfg(any(test, feature = "test-support"))]
pub const PUBKEY_ENV: &str = "TURNOUT_TEST_UPDATER_PUBKEY";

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

    /// Applies [`ENDPOINT_ENV`] and [`PUBKEY_ENV`] when they are set. Setting the
    /// endpoint also allows `http://` on loopback.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_env_overrides(self) -> Result<Self> {
        self.with_overrides(
            std::env::var(ENDPOINT_ENV).ok().as_deref(),
            std::env::var(PUBKEY_ENV).ok().as_deref(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn with_overrides(mut self, endpoint: Option<&str>, pubkey: Option<&str>) -> Result<Self> {
        if let Some(endpoint) = endpoint {
            self.endpoint = Url::parse(endpoint).map_err(|err| {
                crate::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{ENDPOINT_ENV} is not a URL: {err}"),
                ))
            })?;
            self.allow_http_loopback = true;
        }
        if let Some(pubkey) = pubkey {
            self.key = TrustedKey::from_tauri_base64(pubkey)?;
        }
        Ok(self)
    }

    pub(crate) fn allows_http_loopback(&self) -> bool {
        self.allow_http_loopback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{fixture, fixture_text};
    use crate::verify::decode_signature;

    const LOOPBACK_MANIFEST: &str = "http://127.0.0.1:8787/latest.json";

    fn production() -> UpdaterConfig {
        UpdaterConfig::turnout("1.0.0").expect("production config")
    }

    #[test]
    fn no_overrides_keep_the_production_endpoint() {
        let config = production().with_overrides(None, None).expect("config");
        assert_eq!(config.endpoint.as_str(), TURNOUT_ENDPOINT);
        assert!(!config.allows_http_loopback());
    }

    #[test]
    fn an_endpoint_override_allows_loopback_http() {
        let config = production()
            .with_overrides(Some(LOOPBACK_MANIFEST), None)
            .expect("config");
        assert_eq!(config.endpoint.as_str(), LOOPBACK_MANIFEST);
        assert!(config.allows_http_loopback());
    }

    /// Whether `config`'s key verifies the fixture payload, which the test key signed.
    fn verifies_test_payload(config: &UpdaterConfig) -> bool {
        let signature =
            decode_signature(&fixture_text("payload.bin.sig.b64")).expect("fixture signature");
        config
            .key
            .public_key()
            .verify(&fixture("payload.bin"), &signature, false)
            .is_ok()
    }

    #[test]
    fn a_pubkey_override_replaces_the_release_key() {
        assert!(!verifies_test_payload(&production()));
        let config = production()
            .with_overrides(None, Some(&fixture_text("test.pub.b64")))
            .expect("config");
        assert!(verifies_test_payload(&config));
    }

    #[test]
    fn a_bad_override_is_an_error() {
        assert!(
            production()
                .with_overrides(Some("not a url"), None)
                .is_err()
        );
        assert!(
            production()
                .with_overrides(None, Some("not a key"))
                .is_err()
        );
    }
}
