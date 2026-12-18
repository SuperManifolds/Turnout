//! Turnout's updater: reads the `latest.json` release contract of tauri-plugin-updater
//! 2.14.1, downloads and verifies the artifact against the release key, and installs it
//! for each bundle type the way the Tauri builds did. It has no UI and no GPUI dependency.
//!
//! The flow is [`Updater::check`], then [`Updater::download`], then [`Updater::install`].

mod bundle;
mod config;
mod error;
mod install;
mod manifest;
mod payload;
mod target;
mod updater;
mod verify;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use bundle::{InstallContext, InstallPath, detect_bundle_kind};
#[cfg(any(test, feature = "test-support"))]
pub use config::{ENDPOINT_ENV, PUBKEY_ENV};
pub use config::{
    MAX_DOWNLOAD_BYTES, MAX_MANIFEST_BYTES, RELEASES_PAGE, TURNOUT_ENDPOINT, TURNOUT_PUBKEY,
    UpdaterConfig,
};
pub use error::{Error, Result};
pub use install::{CommandOutput, CommandRunner, InstallOutcome, SystemRunner};
pub use manifest::{Manifest, PlatformEntry};
pub use payload::PayloadKind;
pub use target::{BundleKind, Target};
pub use updater::{Progress, Update, Updater, VerifiedPackage, remove_stale_downloads};
pub use verify::TrustedKey;
