//! Helper for auto-launching Turnout when NIMBY Rails starts, via Steam's
//! per-game Launch Options (`%command%` wrapper). Turnout can't safely write
//! Steam's config (the client overwrites `localconfig.vdf` on exit), so instead
//! it hands the user a ready-to-paste string pre-filled with its own path — the
//! same copy-and-paste flow the tutorial uses for tile-source URLs. It also
//! opens the Steam Workshop page of the companion styling mod.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// NIMBY Rails' Steam application id (Weird and Wry).
const NIMBY_APPID: &str = "1134710";
/// Steam Workshop page for the companion "ORM Vertical Layers" styling mod.
pub const WORKSHOP_MOD_URL: &str =
    "https://steamcommunity.com/sharedfiles/filedetails/?id=3763998309";

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NimbyLaunchSetup {
    /// Target OS: `"windows"`, `"linux"`, or `"macos"`.
    pub os: &'static str,
    /// The exact string to paste into NIMBY Rails' Steam Launch Options, or
    /// `None` on macOS (NIMBY has no native macOS build) or if the path is
    /// unavailable.
    pub launch_options: Option<String>,
    /// Whether NIMBY Rails was found installed in a Steam library.
    pub nimby_detected: bool,
}

/// Candidate Steam roots across platforms and install methods.
fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs_next::home_dir() {
        roots.push(home.join(".steam/steam")); // Linux (default)
        roots.push(home.join(".local/share/Steam")); // Linux (alt)
        roots.push(home.join(".var/app/com.valvesoftware.Steam/data/Steam")); // Linux (flatpak)
        roots.push(home.join("Library/Application Support/Steam")); // macOS
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(pf) = std::env::var_os(var) {
            roots.push(PathBuf::from(pf).join("Steam")); // Windows
        }
    }
    roots
}

/// Extract library paths from a `libraryfolders.vdf` body. Each library is a
/// `"path"  "<dir>"` line; other keys are ignored.
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let mut tokens = line.split('"').map(str::trim).filter(|s| !s.is_empty());
            if tokens.next()? != "path" {
                return None;
            }
            // Windows paths are stored with escaped separators (`C:\\Lib`).
            tokens
                .next()
                .map(|p| PathBuf::from(p.replace("\\\\", "\\")))
        })
        .collect()
}

/// True if `appmanifest_<NIMBY_APPID>.acf` exists in any known Steam library.
fn nimby_installed() -> bool {
    let manifest = format!("appmanifest_{NIMBY_APPID}.acf");
    steam_roots().into_iter().any(|root| {
        let steamapps = root.join("steamapps");
        if steamapps.join(&manifest).exists() {
            return true;
        }
        std::fs::read_to_string(steamapps.join("libraryfolders.vdf")).is_ok_and(|vdf| {
            library_paths(&vdf)
                .into_iter()
                .any(|lib| lib.join("steamapps").join(&manifest).exists())
        })
    })
}

/// Build the Launch Options string for `exe` on the current platform. On Linux
/// this writes a small wrapper script next to Turnout's config and points the
/// Launch Options at it; Steam can't reliably parse an inline `&`.
fn launch_options(exe: &str) -> Option<String> {
    if cfg!(target_os = "windows") {
        Some(windows_launch_options(exe))
    } else if cfg!(target_os = "linux") {
        write_linux_wrapper(exe).map(|script| linux_launch_options(&script))
    } else {
        None // macOS: NIMBY Rails has no native build here.
    }
}

/// `cmd /c start "" "<exe>" & start "" %COMMAND%` launches Turnout and then the
/// game, both from the normal Play button.
fn windows_launch_options(exe: &str) -> String {
    format!("cmd /c start \"\" \"{exe}\" & start \"\" %COMMAND%")
}

/// Steam runs the wrapper script with the game command as its arguments.
fn linux_launch_options(script: &Path) -> String {
    format!("\"{}\" %command%", script.display())
}

/// The wrapper script: start Turnout detached, then exec the game command.
#[cfg(any(target_os = "linux", test))]
fn linux_wrapper(exe: &str) -> String {
    let quoted = exe.replace('\'', "'\\''");
    format!("#!/bin/sh\n'{quoted}' &\nexec \"$@\"\n")
}

/// The program Steam should start. Run from an `AppImage`, `current_exe()` is a
/// temporary mount that is gone once Turnout quits, so the `AppImage` file the
/// runtime names in `$APPIMAGE` is used instead.
fn launcher_path(current_exe: Option<PathBuf>, appimage: Option<OsString>) -> Option<String> {
    appimage
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or(current_exe)
        .and_then(|path| path.to_str().map(str::to_owned))
}

/// Write (or refresh) the Linux launch wrapper: start Turnout detached, then
/// exec the game command Steam passes in. Returns its path.
#[cfg(target_os = "linux")]
fn write_linux_wrapper(exe: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = dirs_next::config_dir()?.join("io.sorlie.turnout");
    std::fs::create_dir_all(&dir).ok()?;
    let script = dir.join("launch-nimby.sh");
    std::fs::write(&script, linux_wrapper(exe)).ok()?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).ok()?;
    Some(script)
}

#[cfg(not(target_os = "linux"))]
fn write_linux_wrapper(_exe: &str) -> Option<PathBuf> {
    None
}

/// The launch options to paste into Steam for this OS and install.
#[must_use]
pub fn nimby_launch_setup() -> NimbyLaunchSetup {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "macos"
    };
    let appimage = std::env::var_os("APPIMAGE").filter(|_| cfg!(target_os = "linux"));
    let launch_options =
        launcher_path(std::env::current_exe().ok(), appimage).and_then(|exe| launch_options(&exe));
    NimbyLaunchSetup {
        os,
        launch_options,
        nimby_detected: nimby_installed(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use turnout_core::orm_levels::LEVEL_LAYERS;

    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{
        launcher_path, library_paths, linux_launch_options, linux_wrapper, windows_launch_options,
    };

    #[test]
    fn mod_source_layers_match_level_layers() {
        // The committed mod's `source_layer` names must equal the levels source's
        // layer names, or the mod silently renders nothing.
        let mod_txt = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../mods/orm-vertical-layers/mod.txt"
        ))
        .expect("read committed mod.txt");
        let used: BTreeSet<&str> = mod_txt
            .lines()
            .filter_map(|l| l.trim().strip_prefix("source_layer = "))
            .map(str::trim)
            .collect();
        assert_eq!(
            used,
            BTreeSet::from(LEVEL_LAYERS),
            "mod source_layers drifted from LEVEL_LAYERS: rerun scripts/gen_orm_layers_mod.py"
        );
    }

    #[test]
    fn parses_library_paths() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/u/.local/share/Steam"
	}
	"1"
	{
		"path"		"/mnt/games/SteamLibrary"
		"label"		""
	}
}
"#;
        let paths = library_paths(vdf);
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().any(|p| p.ends_with("SteamLibrary")));
    }

    // The strings below are the ones v0.8.0 hands out for the same paths: a
    // change here breaks the launch options users already pasted into Steam.
    #[test]
    fn windows_launch_options_match_v0_8_0() {
        assert_eq!(
            windows_launch_options(r"C:\Program Files\Turnout\turnout-tauri.exe"),
            r#"cmd /c start "" "C:\Program Files\Turnout\turnout-tauri.exe" & start "" %COMMAND%"#
        );
    }

    #[test]
    fn linux_launch_options_match_v0_8_0() {
        let script = Path::new("/home/jameson/.config/io.sorlie.turnout/launch-nimby.sh");
        assert_eq!(
            linux_launch_options(script),
            r#""/home/jameson/.config/io.sorlie.turnout/launch-nimby.sh" %command%"#
        );
        assert_eq!(
            linux_wrapper("/usr/bin/turnout-tauri"),
            "#!/bin/sh\n'/usr/bin/turnout-tauri' &\nexec \"$@\"\n"
        );
    }

    #[test]
    fn linux_wrapper_quotes_the_entire_appimage_path() {
        let script = linux_wrapper(r#"/home/jameson/Turnout's "$HOME" `date`.AppImage"#);
        assert_eq!(
            script.lines().nth(1),
            Some(r#"'/home/jameson/Turnout'\''s "$HOME" `date`.AppImage' &"#)
        );
    }

    #[test]
    fn an_appimage_launches_from_its_file_not_its_mount() {
        let mount = Some(PathBuf::from(
            "/tmp/.mount_TurnoutXk3F/usr/bin/turnout-tauri",
        ));
        let appimage = Some(OsString::from(
            "/home/jameson/Applications/Turnout.AppImage",
        ));
        assert_eq!(
            launcher_path(mount.clone(), appimage).as_deref(),
            Some("/home/jameson/Applications/Turnout.AppImage")
        );
        assert_eq!(
            launcher_path(mount.clone(), Some(OsString::new())).as_deref(),
            Some("/tmp/.mount_TurnoutXk3F/usr/bin/turnout-tauri")
        );
        assert_eq!(
            launcher_path(Some(PathBuf::from("/usr/bin/turnout-tauri")), None).as_deref(),
            Some("/usr/bin/turnout-tauri")
        );
    }
}
