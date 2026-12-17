//! deb and rpm, installed with `pkexec dpkg -i` and `pkexec rpm -U` like
//! tauri-plugin-updater 2.14.1 does. Its fallbacks that read the user's password through
//! zenity or kdialog into `sudo -S` are left out, so the app never handles the password.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use super::CommandRunner;
use crate::error::{Error, Result};
use crate::target::BundleKind;

const PKEXEC: &str = "pkexec";
/// pkexec's exit code when the user dismissed the authentication dialog.
const PKEXEC_DISMISSED: i32 = 126;
/// pkexec's exit code when the user is not authorized or authentication failed.
const PKEXEC_NOT_AUTHORIZED: i32 = 127;

/// The command that installs `package`, without the `pkexec` in front.
pub(crate) fn package_command(bundle: BundleKind, package: &Path) -> Result<Vec<OsString>> {
    let (tool, flag) = match bundle {
        BundleKind::Deb => ("dpkg", "-i"),
        BundleKind::Rpm => ("rpm", "-U"),
        _ => return Err(Error::UnsupportedInstall),
    };
    let package = std::path::absolute(package)?;
    Ok(vec![tool.into(), flag.into(), package.into_os_string()])
}

pub(super) fn install(
    runner: &dyn CommandRunner,
    bundle: BundleKind,
    package: &Path,
) -> Result<()> {
    let args = package_command(bundle, package)?;
    let output = runner.run(OsStr::new(PKEXEC), &args)?;
    match output.code {
        Some(0) => Ok(()),
        Some(PKEXEC_DISMISSED | PKEXEC_NOT_AUTHORIZED) => Err(Error::AuthorizationCancelled),
        code => Err(Error::PackageInstallFailed(code)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::install::CommandOutput;
    use crate::test_support::FakeRunner;

    fn package() -> PathBuf {
        std::env::temp_dir().join("Turnout-1.2.3.deb")
    }

    #[test]
    fn deb_runs_pkexec_dpkg_install() {
        let runner = FakeRunner::exiting(0);
        install(&runner, BundleKind::Deb, &package()).expect("installs");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, OsString::from("pkexec"));
        assert_eq!(
            calls[0].args,
            vec![
                OsString::from("dpkg"),
                OsString::from("-i"),
                package().into_os_string()
            ]
        );
    }

    #[test]
    fn rpm_runs_pkexec_rpm_upgrade() {
        let runner = FakeRunner::exiting(0);
        let rpm = std::env::temp_dir().join("Turnout-1.2.3.rpm");
        install(&runner, BundleKind::Rpm, &rpm).expect("installs");
        assert_eq!(
            runner.calls()[0].args,
            vec![
                OsString::from("rpm"),
                OsString::from("-U"),
                rpm.into_os_string()
            ]
        );
    }

    #[test]
    fn a_relative_package_path_is_made_absolute() {
        let args = package_command(BundleKind::Deb, Path::new("Turnout.deb")).expect("command");
        assert!(Path::new(&args[2]).is_absolute());
    }

    #[test]
    fn maps_pkexec_and_package_manager_failures() {
        for code in [126, 127] {
            let err = install(&FakeRunner::exiting(code), BundleKind::Deb, &package())
                .expect_err("fails");
            assert!(
                matches!(err, Error::AuthorizationCancelled),
                "{code}: {err}"
            );
        }
        let err = install(&FakeRunner::exiting(1), BundleKind::Deb, &package()).expect_err("fails");
        assert!(matches!(err, Error::PackageInstallFailed(Some(1))), "{err}");
        let killed = FakeRunner::with_output(CommandOutput {
            code: None,
            stderr: String::new(),
        });
        let err = install(&killed, BundleKind::Rpm, &package()).expect_err("fails");
        assert!(matches!(err, Error::PackageInstallFailed(None)), "{err}");
    }

    #[test]
    fn other_bundles_are_not_packages() {
        for bundle in [
            BundleKind::App,
            BundleKind::AppImage,
            BundleKind::Nsis,
            BundleKind::Msi,
        ] {
            assert!(matches!(
                package_command(bundle, &package()),
                Err(Error::UnsupportedInstall)
            ));
        }
    }
}
