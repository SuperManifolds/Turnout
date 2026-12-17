// Copied from tauri-plugin-updater 2.14.1 (src/updater.rs, src/config.rs), adapted to
// build the parameters from `&str` so they are tested on every OS:
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Windows NSIS and MSI. The installer is started with `ShellExecuteW` so it can ask for
//! elevation, and it closes the app, replaces its files and relaunches it. Only the
//! `ShellExecuteW` call is Windows-specific.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

use super::{CommandRunner, InstallOutcome};
use crate::bundle::InstallContext;
use crate::error::{Error, Result};
use crate::target::BundleKind;
use crate::updater::VerifiedPackage;

/// Passive mode (`/P`), update mode, and restart the app when done (`/R`).
const NSIS_ARGS: [&str; 3] = ["/P", "/UPDATE", "/R"];
const NSIS_APP_ARGS: &str = "/ARGS";
const MSI_ARGS: [&str; 3] = ["/passive", "/promptrestart", "AUTOLAUNCHAPP=True"];
const MSIEXEC: &str = "msiexec.exe";

/// Starts the installer and hands over: the app must quit right away so the installer can
/// replace it. The download dir is kept, since the installer runs from it after the app
/// has exited.
pub(super) fn install(
    runner: &dyn CommandRunner,
    ctx: &InstallContext,
    package: VerifiedPackage,
) -> Result<InstallOutcome> {
    let (path, _, dir) = package.into_parts();
    let (file, params) = match ctx.bundle {
        BundleKind::Nsis => (path.into_os_string(), nsis_params(&ctx.launch_args)),
        BundleKind::Msi => (
            msiexec_path(std::env::var_os("SYSTEMROOT")),
            msi_params(&path, &ctx.launch_args),
        ),
        _ => return Err(Error::UnsupportedInstall),
    };
    let kept = dir.keep();
    if let Err(err) = runner.shell_execute(&file, &params) {
        let _ = std::fs::remove_dir_all(kept);
        return Err(Error::ShellExecute(err));
    }
    Ok(InstallOutcome::InstallerLaunched)
}

/// `%SYSTEMROOT%\System32\msiexec.exe`, or `msiexec.exe` from the search path.
fn msiexec_path(system_root: Option<OsString>) -> OsString {
    match system_root {
        Some(root) => {
            let mut path = root;
            path.push("\\System32\\");
            path.push(MSIEXEC);
            path
        }
        None => OsString::from(MSIEXEC),
    }
}

/// `/P /UPDATE /R /ARGS <args>`, the parameters tauri-plugin-updater passes in passive
/// mode with restart after install.
fn nsis_params(launch_args: &[OsString]) -> OsString {
    let mut params: Vec<String> = NSIS_ARGS.iter().map(|arg| (*arg).to_owned()).collect();
    params.push(NSIS_APP_ARGS.to_owned());
    params.extend(
        launch_args
            .iter()
            .map(|arg| escape_nsis_current_exe_arg(&arg.to_string_lossy())),
    );
    OsString::from(params.join(" "))
}

/// `/i "<path>" /passive /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS="<args>"`.
fn msi_params(package: &Path, launch_args: &[OsString]) -> OsString {
    let mut params = OsString::from("/i \"");
    params.push(package.as_os_str());
    params.push("\"");
    for arg in MSI_ARGS {
        params.push(" ");
        params.push(arg);
    }
    let app_args: Vec<String> = launch_args
        .iter()
        .map(|arg| escape_msi_property_arg(&arg.to_string_lossy()))
        .collect();
    params.push(format!(" LAUNCHAPPARGS=\"{}\"", app_args.join(" ")));
    params
}

// adapted from https://github.com/rust-lang/rust/blob/1c047506f94cd2d05228eb992b0a6bbed1942349/library/std/src/sys/args/windows.rs#L174
fn escape_nsis_current_exe_arg(arg: &str) -> String {
    // Compared to std, `/` is escaped too, so NSIS won't read it as the start of an option.
    let quote = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t' || c == '/');
    let mut cmd = String::new();
    if quote {
        cmd.push('"');
    }
    let mut backslashes: usize = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                // Add n+1 backslashes to total 2n+1 before an internal '"'.
                cmd.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        cmd.push(c);
    }
    if quote {
        // Add n backslashes to total 2n before the closing '"'.
        cmd.extend(std::iter::repeat_n('\\', backslashes));
        cmd.push('"');
    }
    cmd
}

fn escape_msi_property_arg(arg: &str) -> String {
    // An empty argument would otherwise get lost in ShellExecute.
    if arg.is_empty() {
        return "\"\"\"\"".to_owned();
    }
    if !arg.contains(' ') && !arg.contains('"') {
        return arg.to_owned();
    }
    let arg = arg.replace('"', r#""""""#);
    if arg.starts_with('-')
        && let Some((name, value)) = arg.split_once('=')
    {
        return format!("{name}=\"\"{value}\"\"");
    }
    format!("\"\"{arg}\"\"")
}

/// Starts `file` with the `open` verb.
#[cfg(windows)]
pub(super) fn shell_execute(file: &OsStr, params: &OsStr) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOW},
        w,
    };

    let wide = |s: &OsStr| {
        s.encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let file = wide(file);
    let params = wide(params);
    // SAFETY: every pointer is a NUL-terminated UTF-16 string that outlives the call, or null.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("open"),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOW,
        )
    };
    let code = result as isize;
    if code <= 32 {
        return Err(shell_execute_error(code));
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn shell_execute(_file: &OsStr, _params: &OsStr) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "ShellExecuteW exists only on Windows",
    ))
}

/// Converts a failed `ShellExecuteW` return value (`<= 32`) into an error. `ShellExecuteW`
/// reports failures through its return value, not reliably through `GetLastError`.
#[cfg(windows)]
fn shell_execute_error(code: isize) -> io::Error {
    use io::{Error, ErrorKind};
    use windows_sys::Win32::{
        Foundation::ERROR_BAD_FORMAT,
        UI::Shell::{
            SE_ERR_ACCESSDENIED, SE_ERR_ASSOCINCOMPLETE, SE_ERR_DDEBUSY, SE_ERR_DDEFAIL,
            SE_ERR_DDETIMEOUT, SE_ERR_DLLNOTFOUND, SE_ERR_FNF, SE_ERR_NOASSOC, SE_ERR_OOM,
            SE_ERR_PNF, SE_ERR_SHARE,
        },
    };

    let Ok(error) = u32::try_from(code) else {
        return Error::other(format!("ShellExecuteW failed with code {code}"));
    };
    match error {
        0 => Error::new(
            ErrorKind::OutOfMemory,
            "the system is out of memory or resources",
        ),
        // SE_ERR_FNF, SE_ERR_PNF, SE_ERR_ACCESSDENIED (also returned when the user declines
        // the UAC prompt), SE_ERR_OOM and ERROR_BAD_FORMAT share the Win32 error code values.
        SE_ERR_FNF | SE_ERR_PNF | SE_ERR_ACCESSDENIED | SE_ERR_OOM | ERROR_BAD_FORMAT => {
            Error::from_raw_os_error(error as i32)
        }
        SE_ERR_SHARE => Error::other("a sharing violation occurred"),
        SE_ERR_ASSOCINCOMPLETE | SE_ERR_NOASSOC => {
            Error::other("no application is associated with the installer")
        }
        SE_ERR_DDETIMEOUT | SE_ERR_DDEFAIL | SE_ERR_DDEBUSY => {
            Error::other("the DDE transaction failed")
        }
        SE_ERR_DLLNOTFOUND => Error::other("the specified DLL was not found"),
        _ => Error::other(format!("ShellExecuteW failed with code {code}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nsis_params_are_passive_update_and_restart() {
        assert_eq!(nsis_params(&[]), OsString::from("/P /UPDATE /R /ARGS"));
        let args = [OsString::from("--flag"), OsString::from("some space")];
        assert_eq!(
            nsis_params(&args),
            OsString::from("/P /UPDATE /R /ARGS --flag \"some space\"")
        );
    }

    #[test]
    fn msi_params_quote_the_package_and_relaunch_the_app() {
        let package = Path::new(
            r"C:\Users\Some User\AppData\Local\Temp\Turnout-1.2.3-updater-ab12\Turnout-1.2.3-installer.msi",
        );
        assert_eq!(
            msi_params(package, &[]),
            OsString::from(
                r#"/i "C:\Users\Some User\AppData\Local\Temp\Turnout-1.2.3-updater-ab12\Turnout-1.2.3-installer.msi" /passive /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS="""#
            )
        );
        assert_eq!(
            msi_params(
                Path::new("a.msi"),
                &[OsString::from("--flag"), OsString::from("")]
            ),
            OsString::from(
                r#"/i "a.msi" /passive /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS="--flag """"""#
            )
        );
    }

    #[test]
    fn msiexec_comes_from_systemroot() {
        assert_eq!(
            msiexec_path(Some(OsString::from(r"C:\Windows"))),
            OsString::from(r"C:\Windows\System32\msiexec.exe")
        );
        assert_eq!(msiexec_path(None), OsString::from("msiexec.exe"));
    }

    // The escaping cases below are tauri-plugin-updater 2.14.1's own.
    const CASES: [&str; 11] = [
        "something",
        "--flag",
        "--empty=",
        "--arg=value",
        "some space",
        "--arg value",
        "--arg=unwrapped space",
        "--arg=\"wrapped\"",
        "--arg=\"wrapped space\"",
        "--arg=midword\"wrapped space\"",
        "",
    ];

    #[test]
    fn escapes_msi_arguments_like_tauri() {
        let escaped = [
            "something",
            "--flag",
            "--empty=",
            "--arg=value",
            "\"\"some space\"\"",
            "\"\"--arg value\"\"",
            "--arg=\"\"unwrapped space\"\"",
            r#"--arg=""""""wrapped"""""""#,
            r#"--arg=""""""wrapped space"""""""#,
            r#"--arg=""midword""""wrapped space"""""""#,
            "\"\"\"\"",
        ];
        for (orig, expected) in CASES.iter().zip(escaped) {
            assert_eq!(escape_msi_property_arg(orig), expected, "{orig}");
        }
    }

    #[test]
    fn escapes_nsis_arguments_like_tauri() {
        let escaped = [
            "something",
            "--flag",
            "--empty=",
            "--arg=value",
            "\"some space\"",
            "\"--arg value\"",
            "\"--arg=unwrapped space\"",
            "--arg=\\\"wrapped\\\"",
            "\"--arg=\\\"wrapped space\\\"\"",
            "\"--arg=midword\\\"wrapped space\\\"\"",
            "\"\"",
        ];
        for (orig, expected) in CASES.iter().zip(escaped) {
            assert_eq!(escape_nsis_current_exe_arg(orig), expected, "{orig}");
        }
    }

    #[test]
    fn escapes_backslashes_before_quotes_for_nsis() {
        assert_eq!(escape_nsis_current_exe_arg(r"C:\dir\"), r"C:\dir\");
        assert_eq!(
            escape_nsis_current_exe_arg(r"C:\my dir\"),
            r#""C:\my dir\\""#
        );
        assert_eq!(escape_nsis_current_exe_arg(r#"a\"b"#), r#"a\\\"b"#);
    }
}
