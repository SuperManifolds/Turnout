use std::io;
use std::path::PathBuf;

use reqwest::{StatusCode, Url};

use crate::payload::PayloadKind;

pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong while checking for, downloading or installing an update.
#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("the update server answered with HTTP {0}")]
    Status(StatusCode),
    #[error("refusing to fetch an update over a connection that is not https: {0}")]
    InsecureUrl(Url),
    #[error("the update is larger than the {limit} byte limit")]
    TooLarge { limit: u64 },
    #[error("the update download ended after {received} of {expected} bytes")]
    LengthMismatch { expected: u64, received: u64 },
    #[error("the update manifest is not valid: {0}")]
    Manifest(#[from] serde_json::Error),
    #[error("the update manifest has an invalid version: {0}")]
    Version(#[from] semver::Error),
    #[error("the update manifest has an invalid pub_date: {0}")]
    PubDate(String),
    #[error("the update manifest has no entry for this platform (tried {})", tried.join(", "))]
    TargetNotFound { tried: Vec<String> },
    #[error("updates are not supported on this operating system or architecture")]
    UnsupportedPlatform,
    #[error("updates are not supported for this kind of install")]
    UnsupportedInstall,
    #[error(
        "the bundle type marker in this binary was never patched by the packager, so the kind of install is unknown"
    )]
    UnpatchedBundleMarker,
    #[error("this copy of Turnout can't update itself ({0}). Download the new version from {RELEASES_PAGE}", RELEASES_PAGE = crate::config::RELEASES_PAGE)]
    ManualUpdate(&'static str),
    #[error("the update key is not a valid minisign public key: {0}")]
    Key(minisign_verify::Error),
    #[error("the update signature is invalid: {0}")]
    Signature(minisign_verify::Error),
    #[error("the update signature is not base64 of a minisign signature file")]
    SignatureEncoding,
    #[error("the update signature does not say which version it was signed for")]
    MissingSignedVersion,
    #[error(
        "the update was signed for version {signed} but the manifest announced version {announced}"
    )]
    SignedVersionMismatch { signed: String, announced: String },
    #[error("the downloaded file is not a {expected}")]
    InvalidPayload { expected: PayloadKind },
    #[error("the update executable is for a different processor architecture")]
    WrongArchitecture,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("no temporary directory is on the same volume as the app")]
    TempDirNotOnSameVolume,
    #[error(
        "installing the update failed and the previous app could not be put back; it was kept at {0}"
    )]
    PreviousAppNotRestored(PathBuf),
    #[error("the request for administrator rights was cancelled or refused")]
    AuthorizationCancelled,
    #[error("the package manager failed to install the update (exit code {0:?})")]
    PackageInstallFailed(Option<i32>),
    #[error("the installer could not be started: {0}")]
    ShellExecute(io::Error),
}

impl Error {
    /// Whether retrying the same request later may succeed: network failures, server
    /// errors, rate limiting and I/O timeouts.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Http(err) => {
                err.is_timeout() || err.is_connect() || err.is_request() || err.is_body()
            }
            Self::Status(status) => {
                status.is_server_error() || *status == StatusCode::TOO_MANY_REQUESTS
            }
            Self::LengthMismatch { .. } => true,
            Self::Io(err) => matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ),
            _ => false,
        }
    }
}
