"""The updater manifest contract shared by make_latest_json.py and verify_release.py.

Every install of Turnout asks `releases/latest/download/latest.json` for its
platform key. The Tauri updater tries `{os}-{arch}-{bundle}` first, then the bare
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


def release_base_url(repo: str, tag: str) -> str:
    """Download URL prefix pinned to one tag. `releases/latest/download` would
    serve a newer release's asset once one is published, and the signature in
    this manifest would no longer match it."""
    return f"https://github.com/{repo}/releases/download/{tag}"


def asset_url(base_url: str, asset: str) -> str:
    return f"{base_url.rstrip('/')}/{asset}"
