# Releasing Turnout

Every Turnout install asks `releases/latest/download/latest.json` whether a newer
version exists. That file decides who updates, so a release reaches users in
stages by publishing it with a subset of its platform keys first, then the full
set.

## Build a release or a release candidate

The release's version is the one in `crates/turnout-app/Cargo.toml` (and its
`Cargo.lock` entry; `python3 .github/scripts/set_app_version.py 1.1.0` sets
both). The tag names it, or a candidate of it:

- `v1.0.0` builds the committed version. The tag must match it.
- `v1.0.0-rc.3` builds a candidate of the committed `1.0.0`: the build lanes
  stamp `1.0.0-rc.3` into the crate, so no version commit is needed. Only
  `-<label>.<n>` suffixes are accepted, since the MSI turns them into
  `1.0.0.3`. A candidate's draft is a pre-release.

1. Tag the commit and push the tag:
   `git tag v1.0.0-rc.3 <sha> && git push origin v1.0.0-rc.3`.
2. The tag runs `.github/workflows/release.yml`: it builds and signs every
   bundle, runs the backward bridge (v0.8.0 to the candidate) and the forward
   bridge (the candidate to the next version) on every bundle type and arch, and
   uploads every asset with a 15-key `latest.json` to a draft release. Drafts are
   invisible to `releases/latest`, so nobody updates yet.
3. Watch it: `gh run watch -R SuperManifolds/Turnout <run id>`. Publish nothing
   unless every bridge lane is green.

A manual run requires a tag input and creates a signed draft too:
`gh workflow run release.yml -R SuperManifolds/Turnout --ref <branch> -f tag=v1.0.0-rc.3`.
Pull requests that touch the pipeline use a throwaway updater key, skip Apple
signing and create no release.

Linux packaging runs without the updater key. `package_linux.sh` verifies each
linuxdeploy download against its SHA-256 and reuses its type-2 runtime. When
updating the pin, check both architectures' runtime sizes and ELF section
offsets. A fresh GitHub-hosted job signs the six Linux assets for each build.
`verify_release.py` checks the Mach-O and AppImage runtime architectures as
well as the signatures.

A throwaway rehearsal is cleaned up with
`gh release delete <tag> -R SuperManifolds/Turnout --yes --cleanup-tag`.

## macOS runners

`agent-mac` builds for Apple Silicon and cross-compiles for Intel. It runs
the Apple Silicon probe and bridge. Fork pull requests use GitHub's
`macos-latest` for those jobs. The Intel probe and bridge always run on
`macos-15-intel`.

The self-hosted runner keeps Cargo output under
`$RUNNER_WORKSPACE/turnout-target/` in separate `ci` and `release` directories.
It skips the GitHub Actions Cargo caches. The macOS and AppImage bridges each
create their own temporary home and data directories. Run installer bridges
only on disposable systems: Windows requires a GitHub-hosted runner, and
deb/rpm require a fresh Docker container with `TURNOUT_DISPOSABLE_BRIDGE=1`.

Each signed build imports the certificate into a private keychain under
`$RUNNER_TEMP`. The bundle step passes that keychain to `codesign` without
changing the user's search list. Cleanup runs even if bundling fails.

## Publish in stages

The keys, the asset each names, and the bundle types that read them are in
`.github/scripts/release_manifest.py`. An install looks for
`{os}-{arch}-{bundle}` first and then the bare `{os}-{arch}`. An install whose
keys are both missing finds no update and keeps its version (v0.8.x stays
silent about it). The bare key names one bundle's asset (the MSI on Windows,
the AppImage on Linux), so `--only` refuses a bare key without every bundle key
of its os and arch: otherwise a deb install would download the AppImage.

Needs `gh`, Python 3 and minisign. From the repo root, with `TAG=v1.0.0`:

1. Download the draft:
   ```sh
   gh release download "$TAG" -R SuperManifolds/Turnout -D release
   ```
2. Write the first stage's manifest, for example Apple Silicon only, and check it:
   ```sh
   keys=darwin-aarch64,darwin-aarch64-app
   python3 .github/scripts/make_latest_json.py --version "${TAG#v}" --tag "$TAG" \
     --dist release --only "$keys" -o release/latest.json
   python3 .github/scripts/verify_release.py release/latest.json --dist release \
     --config crates/turnout-app/tauri.conf.json --version "${TAG#v}" --tag "$TAG" --only "$keys"
   ```
3. Replace the draft's manifest and publish the release:
   ```sh
   gh release upload "$TAG" -R SuperManifolds/Turnout --clobber release/latest.json
   gh release edit "$TAG" -R SuperManifolds/Turnout --draft=false --latest
   ```
   From now on the stage's installs are offered the update. Everyone else keeps
   their version, though the download links in the README serve the new assets.
4. Watch crash reports and issues. Each later stage adds keys to `keys` and
   repeats steps 2 and 3 (without `--draft=false`, the release is already out).
5. Omit `--only` for the last stage. An empty `--only` value is an error.
   The full `latest.json` has all 15 keys, and
   `verify_release.py` without `--only` must pass on it.

A suggested order: `darwin-aarch64,darwin-aarch64-app`, then add
`darwin-x86_64,darwin-x86_64-app`, then `windows-x86_64-nsis`, then
`windows-x86_64,windows-x86_64-msi`, then the Linux keys per arch, then all.

To stop a stage, upload the previous stage's `latest.json` again, omitting
both the affected bundle key and its bare fallback. Turnout rechecks before
downloading, including after wake. If a platform is missing or the manifest
offers no update, an open prompt cannot install the withdrawn build.

For an emergency withdrawal, also take the affected asset offline at its
tag-pinned URL. v0.8.x can fall back to the original offer even after the
manifest changes. Neither step can recall a completed download or roll back
an installed update.

## Known limits

- deb: the package depends on `libxkbcommon-x11-0` (GPUI's X11 backend), which
  v0.8.0's package didn't need. v0.8.x updates with `dpkg -i`, which doesn't
  fetch dependencies, so on a desktop without that library the update leaves
  `turnout` unconfigured; `sudo apt -f install` repairs it. GNOME (mutter) and
  Qt depend on it, so most Ubuntu desktops have it. The bridge container counts
  it as part of the desktop and refuses any other new dependency.
- AppImage: the image leaves every `libxcb*` library to the host, since a
  bundled copy breaks the host's Vulkan driver, so it needs the host's
  `libxcb-xkb1` and `libxkbcommon-x11-0` (the same desktops as the deb above).
- rpm: the Linux binaries are built on Ubuntu 22.04 and link its ICU 70,
  libjpeg 8 and libuv, which Fedora doesn't ship, so neither v0.8.x nor 1.0
  starts on Fedora. The rpm declares no library Requires (as v0.8.0's didn't),
  so `rpm -U` still takes the update. The rpm bridge checks the update and the
  package only.
  Fedora 45 and later also refuse unsigned packages, so v0.8.x rpm installs
  there can't update at all; the rpm lanes run on Fedora 44.
- Windows: mbgl needs a working Vulkan device. The Windows bridge lanes
  check group and CartoMetro tiles and skip the ORM tile. The `Vulkan preflight
  (build N)` log group shows whether the app could create a Vulkan device on
  that runner.
