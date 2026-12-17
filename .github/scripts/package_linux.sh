#!/usr/bin/env bash
# Package the Linux release artifacts from an already-built binary: a deb
# (cargo-deb), an rpm (cargo-generate-rpm) and an AppImage (linuxdeploy without
# the GTK plugin). Each format gets its own copy of the binary with the bundle
# marker patched for that format; the build output is restored afterwards.
#
# Run from the repo root after `cargo build --release --locked -p turnout-app`.
# Needs cargo-deb, cargo-generate-rpm, python3 and curl on PATH.
#
# Positional: <arch: x86_64|aarch64> <output dir>
# Writes Turnout_{amd64,arm64}.deb, Turnout_{x86_64,aarch64}.rpm and
# Turnout_{amd64,aarch64}.AppImage, the asset names v0.8.0 published.
set -euo pipefail

arch="$1"; out="$2"

# linuxdeploy pinned by commit, the build tauri-bundler 2.11.1 downloads.
LINUXDEPLOY_COMMIT=07333c6
LINUXDEPLOY_URL="https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-${LINUXDEPLOY_COMMIT}/linuxdeploy-${arch}.AppImage"
# Display libraries the host must provide: a bundled copy shadows the host's
# newer one and breaks its Vulkan driver.
HOST_LIBS=("libxcb*" "libwayland*")

case "$arch" in
  x86_64) deb_arch=amd64; appimage_arch=amd64 ;;
  aarch64) deb_arch=arm64; appimage_arch=aarch64 ;;
  *) echo "unsupported arch: $arch" >&2; exit 1 ;;
esac

root="$(pwd)"
scripts="$root/.github/scripts"
crate="$root/crates/turnout-app"
bin="$root/target/release/turnout-tauri"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$crate/Cargo.toml" | head -1)"
# rpm versions can't hold '-'; '~' sorts a pre-release before its release.
rpm_version="${version//-/\~}"

[ -x "$bin" ] || { echo "missing $bin; build turnout-app first" >&2; exit 1; }
mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d)"
cp -p "$bin" "$work/turnout-tauri.unpatched"
restore() { cp -p "$work/turnout-tauri.unpatched" "$bin"; }
trap 'restore; rm -rf "$work"' EXIT

with_marker() {
  restore
  python3 "$scripts/patch_bundle_kind.py" "$bin" "$1"
}

echo "::group::deb"
with_marker deb
cargo deb -p turnout-app --no-build --no-strip -o "$out/Turnout_${deb_arch}.deb"
echo "::endgroup::"

echo "::group::rpm"
with_marker rpm
cargo generate-rpm -p crates/turnout-app --payload-compress gzip \
  -s "version = \"$rpm_version\"" -o "$out/Turnout_${arch}.rpm"
echo "::endgroup::"

echo "::group::AppImage"
with_marker appimage
linuxdeploy="$work/linuxdeploy-${arch}.AppImage"
curl -fsSL --retry 3 -o "$linuxdeploy" "$LINUXDEPLOY_URL"
chmod +x "$linuxdeploy"
mkdir -p "$work/icon"
# linuxdeploy names the icon after the desktop file's Icon= entry.
cp "$crate/icons/icon.png" "$work/icon/turnout-tauri.png"
excludes=()
for lib in "${HOST_LIBS[@]}"; do excludes+=(--exclude-library "$lib"); done
LDAI_OUTPUT="$out/Turnout_${appimage_arch}.AppImage" ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 \
  "$linuxdeploy" --appimage-extract-and-run \
  --appdir "$work/Turnout.AppDir" \
  --executable "$bin" \
  --desktop-file "$root/packaging/linux/Turnout.desktop" \
  --icon-file "$work/icon/turnout-tauri.png" \
  "${excludes[@]}" \
  --output appimage
chmod +x "$out/Turnout_${appimage_arch}.AppImage"

# Gate: no host display library inside the image.
(cd "$work" && "$out/Turnout_${appimage_arch}.AppImage" --appimage-extract >/dev/null)
bundled="$(cd "$work/squashfs-root" && find . \( -name 'libxcb*.so*' -o -name 'libwayland*.so*' \) -print)"
if [ -n "$bundled" ]; then
  echo "::error::the AppImage bundles host display libraries:"; echo "$bundled"; exit 1
fi
echo "::endgroup::"

restore
ls -l "$out"
