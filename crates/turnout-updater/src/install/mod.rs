//! Installs a verified package for each bundle kind, with the steps tauri-plugin-updater
//! 2.14.1 uses. Every module compiles wherever it can (the app bundle and `AppImage` steps
//! on every Unix, the package and Windows installer steps everywhere), so the tests
//! exercise them on each CI lane; processes are started only through [`CommandRunner`].

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::process::Command;

use crate::bundle::InstallContext;
use crate::error::{Error, Result};
use crate::payload::PayloadKind;
use crate::target::BundleKind;
use crate::updater::VerifiedPackage;

#[cfg(unix)]
mod app_bundle;
#[cfg(unix)]
mod appimage;
mod linux_pkg;
mod windows;

/// What the app does after a successful install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The new version is in place; restart the app, from `relaunch` when it is set
    /// (macOS, `AppImage`, deb, rpm).
    RestartRequired { relaunch: Option<PathBuf> },
    /// A Windows installer is running and will replace and relaunch the app: quit now.
    InstallerLaunched,
}

/// The result of a command run by a [`CommandRunner`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit code, `None` when the process was killed by a signal.
    pub code: Option<i32>,
    pub stderr: String,
}

impl CommandOutput {
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// Starts processes for the installers: `pkexec`, `osascript`, `touch`, and the Windows
/// installers through `ShellExecuteW`. Tests replace it so no installer ever runs.
pub trait CommandRunner: Send + Sync {
    /// Runs `program` with `args` to completion.
    fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<CommandOutput>;
    /// Starts `file` with the `open` verb and `params` and returns without waiting, so
    /// Windows can show the UAC prompt an installer asks for.
    fn shell_execute(&self, file: &OsStr, params: &OsStr) -> io::Result<()>;
}

/// The real [`CommandRunner`].
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<CommandOutput> {
        let output = Command::new(program).args(args).output()?;
        Ok(CommandOutput {
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn shell_execute(&self, file: &OsStr, params: &OsStr) -> io::Result<()> {
        windows::shell_execute(file, params)
    }
}

pub(crate) fn install(
    ctx: &InstallContext,
    runner: &dyn CommandRunner,
    package: VerifiedPackage,
) -> Result<InstallOutcome> {
    ctx.require_install_path()?;
    let expected = PayloadKind::for_bundle(ctx.bundle);
    if package.payload() != expected {
        return Err(Error::InvalidPayload { expected });
    }
    match ctx.bundle {
        #[cfg(unix)]
        BundleKind::App => {
            app_bundle::install(runner, ctx.require_install_path()?, package.path())?;
            Ok(InstallOutcome::RestartRequired { relaunch: None })
        }
        #[cfg(unix)]
        BundleKind::AppImage => {
            appimage::install(ctx.require_install_path()?, package.path())?;
            Ok(InstallOutcome::RestartRequired {
                relaunch: ctx.relaunch_path.clone(),
            })
        }
        #[cfg(not(unix))]
        BundleKind::App | BundleKind::AppImage => Err(Error::UnsupportedInstall),
        BundleKind::Deb | BundleKind::Rpm => {
            linux_pkg::install(runner, ctx.bundle, package.path())?;
            Ok(InstallOutcome::RestartRequired {
                relaunch: ctx.relaunch_path.clone(),
            })
        }
        BundleKind::Nsis | BundleKind::Msi => windows::install(runner, ctx, package),
    }
}
