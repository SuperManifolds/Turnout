use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use reqwest::header::{ACCEPT, HeaderValue};
use reqwest::{StatusCode, Url};
use semver::Version;

use crate::bundle::InstallContext;
use crate::config::{MAX_MANIFEST_BYTES, UpdaterConfig};
use crate::error::{Error, Result};
use crate::install::{CommandRunner, InstallOutcome, SystemRunner};
use crate::manifest::Manifest;
use crate::payload::{PayloadKind, SNIFF_LEN};
use crate::target::Target;
use crate::verify::{decode_signature, verify_signed_version};

const ACCEPT_JSON: &str = "application/json";
const ACCEPT_BINARY: &str = "application/octet-stream";
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];
/// Prefix of the per-download temp dirs, `Turnout-<version>-updater-<random>`.
const DOWNLOAD_DIR_PREFIX: &str = "Turnout-";
const DOWNLOAD_DIR_INFIX: &str = "-updater-";

/// A newer release, found by [`Updater::check`].
#[derive(Clone, Debug)]
pub struct Update {
    pub version: Version,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    /// The `latest.json` platform key the artifact was taken from.
    pub key: String,
    pub url: Url,
    signature: String,
}

/// Download progress: bytes so far and the total when the server sent one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// A downloaded artifact whose signature, signed version and format have been checked.
/// Only [`Updater::download`] makes one, so nothing unverified reaches
/// [`Updater::install`]. Dropping it deletes the download.
#[derive(Debug)]
pub struct VerifiedPackage {
    path: PathBuf,
    version: Version,
    payload: PayloadKind,
    dir: tempfile::TempDir,
}

impl VerifiedPackage {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn version(&self) -> &Version {
        &self.version
    }

    #[must_use]
    pub fn payload(&self) -> PayloadKind {
        self.payload
    }

    pub(crate) fn into_parts(self) -> (PathBuf, Version, tempfile::TempDir) {
        (self.path, self.version, self.dir)
    }
}

/// Checks for, downloads and installs Turnout updates. Network calls need a tokio
/// runtime; [`Updater::install`] blocks and belongs on a background thread.
pub struct Updater {
    config: UpdaterConfig,
    ctx: InstallContext,
    http: reqwest::Client,
    runner: Box<dyn CommandRunner>,
}

impl Updater {
    pub fn new(config: UpdaterConfig, ctx: InstallContext) -> Result<Self> {
        Self::with_runner(config, ctx, Box::new(SystemRunner))
    }

    /// Like [`Updater::new`], with the seam that runs installers and package managers.
    pub fn with_runner(
        config: UpdaterConfig,
        ctx: InstallContext,
        runner: Box<dyn CommandRunner>,
    ) -> Result<Self> {
        let user_agent = format!("Turnout/{}", config.current_version);
        let mut builder = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout);
        if config.allows_http_loopback() {
            builder = builder.no_proxy();
        } else {
            builder = builder.https_only(true);
        }
        Ok(Self {
            http: builder.build()?,
            config,
            ctx,
            runner,
        })
    }

    #[must_use]
    pub fn context(&self) -> &InstallContext {
        &self.ctx
    }

    #[must_use]
    pub fn current_version(&self) -> &Version {
        &self.config.current_version
    }

    /// Fetches the manifest. Returns `None` unless it announces a version strictly greater
    /// than the running one; a release that is not newer is never an error, even with no
    /// entry for this platform.
    pub async fn check(&self) -> Result<Option<Update>> {
        let response = match self.get(&self.config.endpoint, ACCEPT_JSON).await {
            Err(Error::Status(
                StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::GONE,
            )) => {
                return Ok(None);
            }
            result => result?,
        };
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let body = read_limited(response, MAX_MANIFEST_BYTES).await?;
        let manifest = Manifest::parse(&body)?;
        if manifest.version <= self.config.current_version {
            return Ok(None);
        }
        let target = Target::current(self.ctx.bundle).ok_or(Error::UnsupportedPlatform)?;
        let (key, entry) = manifest.select(&target)?;
        Ok(Some(Update {
            key: key.to_owned(),
            url: entry.url.clone(),
            signature: entry.signature.clone(),
            version: manifest.version,
            notes: manifest.notes,
            pub_date: manifest.pub_date,
        }))
    }

    /// Streams the artifact to a temp file while hashing it, then checks the signature,
    /// the signed version and the file format. Anything that fails deletes the file.
    pub async fn download(
        &self,
        update: &Update,
        mut progress: impl FnMut(Progress) + Send,
    ) -> Result<VerifiedPackage> {
        self.ctx.require_install_path()?;
        // Decode the signature and check its key before downloading anything.
        let signature = decode_signature(&update.signature)?;
        let mut verifier = self
            .config
            .key
            .public_key()
            .verify_stream(&signature)
            .map_err(Error::Signature)?;
        let payload = PayloadKind::for_bundle(self.ctx.bundle);

        let dir = tempfile::Builder::new()
            .prefix(&format!(
                "{DOWNLOAD_DIR_PREFIX}{}{DOWNLOAD_DIR_INFIX}",
                update.version
            ))
            .tempdir_in(&self.config.download_root)?;
        let path = dir.path().join(payload.file_name(&update.version));
        let mut file = File::create(&path)?;

        let mut response = self.get(&update.url, ACCEPT_BINARY).await?;
        let limit = self.config.max_download_bytes;
        let total = response.content_length();
        if total.is_some_and(|total| total > limit) {
            return Err(Error::TooLarge { limit });
        }
        let mut head = Vec::with_capacity(SNIFF_LEN);
        let mut downloaded = 0u64;
        while let Some(chunk) = response.chunk().await? {
            downloaded += chunk.len() as u64;
            if downloaded > limit {
                return Err(Error::TooLarge { limit });
            }
            let wanted = SNIFF_LEN.saturating_sub(head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..wanted]);
            verifier.update(&chunk);
            file.write_all(&chunk)?;
            progress(Progress { downloaded, total });
        }
        if let Some(expected) = total
            && expected != downloaded
        {
            return Err(Error::LengthMismatch {
                expected,
                received: downloaded,
            });
        }
        file.sync_all()?;
        drop(file);

        verifier.finalize().map_err(Error::Signature)?;
        // The trusted comment is only covered by the signature, so it is read after it verified.
        verify_signed_version(
            signature.trusted_comment(),
            &update.version,
            self.config.require_signed_version,
        )?;
        if !payload.matches(&head) {
            return Err(Error::InvalidPayload { expected: payload });
        }
        Ok(VerifiedPackage {
            path,
            version: update.version.clone(),
            payload,
            dir,
        })
    }

    /// Installs a verified package for this app's bundle kind. Blocks on file and process
    /// work, so run it off the UI thread.
    pub fn install(&self, package: VerifiedPackage) -> Result<InstallOutcome> {
        crate::install::install(&self.ctx, self.runner.as_ref(), package)
    }

    async fn get(&self, url: &Url, accept: &'static str) -> Result<reqwest::Response> {
        self.require_secure(url)?;
        let response = self
            .http
            .get(url.clone())
            .header(ACCEPT, HeaderValue::from_static(accept))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::Status(status));
        }
        Ok(response)
    }

    fn require_secure(&self, url: &Url) -> Result<()> {
        let loopback = url.scheme() == "http"
            && self.config.allows_http_loopback()
            && url
                .host_str()
                .is_some_and(|host| LOOPBACK_HOSTS.contains(&host));
        if url.scheme() == "https" || loopback {
            Ok(())
        } else {
            Err(Error::InsecureUrl(url.clone()))
        }
    }
}

/// Reads a whole response body, refusing one larger than `limit` bytes.
async fn read_limited(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>> {
    if response.content_length().is_some_and(|len| len > limit) {
        return Err(Error::TooLarge { limit });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if (body.len() + chunk.len()) as u64 > limit {
            return Err(Error::TooLarge { limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Deletes download dirs that earlier runs left in `root`. A Windows installer's dir is
/// kept for the installer to run from, and nothing else removes it.
pub fn remove_stale_downloads(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_download =
            name.starts_with(DOWNLOAD_DIR_PREFIX) && name.contains(DOWNLOAD_DIR_INFIX);
        if is_download && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            // A dir still in use (a running installer) fails to delete and is tried next launch.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests;
