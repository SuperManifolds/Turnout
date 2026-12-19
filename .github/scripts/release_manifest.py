"""The updater manifest contract shared by make_latest_json.py and verify_release.py.

Turnout 1.x reads latest.json from updates.sorlie.io and 0.8.x reads it from
GitHub. The Tauri updater tries `{os}-{arch}-{bundle}` first, then the bare
`{os}-{arch}`, so the bare keys point at the asset installs without a bundle
marker reach: the MSI on Windows, the AppImage on Linux and the app on macOS.
A release without one of these keys strands the installs that ask for it.
"""

DEFAULT_REPO = "SuperManifolds/Turnout"

# latest.json platform key -> release asset name, as v0.8.0 published them.
PLATFORM_ASSETS = {
    "darwin-x86_64": "Turnout_x64.app.tar.gz",
    "darwin-x86_64-app": "Turnout_x64.app.tar.gz",
    "darwin-aarch64": "Turnout_aarch64.app.tar.gz",
    "darwin-aarch64-app": "Turnout_aarch64.app.tar.gz",
    "windows-x86_64": "Turnout_x64.msi",
    "windows-x86_64-msi": "Turnout_x64.msi",
    "windows-x86_64-nsis": "Turnout_x64_setup.exe",
    "linux-x86_64": "Turnout_amd64.AppImage",
    "linux-x86_64-appimage": "Turnout_amd64.AppImage",
    "linux-x86_64-deb": "Turnout_amd64.deb",
    "linux-x86_64-rpm": "Turnout_x86_64.rpm",
    "linux-aarch64": "Turnout_aarch64.AppImage",
    "linux-aarch64-appimage": "Turnout_aarch64.AppImage",
    "linux-aarch64-deb": "Turnout_arm64.deb",
    "linux-aarch64-rpm": "Turnout_aarch64.rpm",
}

assert len(PLATFORM_ASSETS) == 15


def selected_assets(only: str | None) -> dict[str, str]:
    """The platform keys a manifest carries: all 15, or the comma-separated
    subset `only` names, for staged publishing (RELEASING.md). An install whose
    key is left out keeps its current version."""
    if only is None:
        return dict(PLATFORM_ASSETS)
    keys = [key.strip() for key in only.split(",") if key.strip()]
    unknown = sorted(set(keys) - set(PLATFORM_ASSETS))
    if unknown:
        raise SystemExit(f"unknown platform keys: {', '.join(unknown)}")
    if not keys:
        raise SystemExit("--only names no platform key")
    # An install whose `{os}-{arch}-{bundle}` key is missing falls back to the
    # bare `{os}-{arch}` key, which names another bundle's asset on Windows and
    # Linux (a deb install would get the AppImage). A bare key goes out only
    # with every bundle key of its os and arch.
    for bare in (key for key in keys if key.count("-") == 1):
        stranded = sorted(key for key in PLATFORM_ASSETS if key.startswith(f"{bare}-") and key not in keys)
        if stranded:
            raise SystemExit(f"{bare} needs {', '.join(stranded)} in the same stage")
    return {key: PLATFORM_ASSETS[key] for key in PLATFORM_ASSETS if key in keys}


def release_base_url(repo: str, tag: str | None, base_url: str | None = None) -> str:
    """Use a versioned asset directory so later releases can't change the
    bytes covered by this manifest's signatures. Default to the GitHub tag."""
    if base_url:
        return base_url
    if not tag:
        raise SystemExit("--tag is required without --base-url")
    return f"https://github.com/{repo}/releases/download/{tag}"


def asset_url(base_url: str, asset: str) -> str:
    return f"{base_url.rstrip('/')}/{asset}"
