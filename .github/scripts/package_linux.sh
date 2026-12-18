#!/usr/bin/env bash
# Package the Linux release artifacts from an already-built binary: a deb
# (cargo-deb), an rpm (cargo-generate-rpm) and an AppImage (linuxdeploy without
# the GTK plugin). Each format gets its own copy of the binary with the bundle
# marker patched for that format; the build output is restored afterwards.
#
# Run from the repo root after `cargo build --release --locked -p turnout-app`.
# Needs cargo-deb, cargo-generate-rpm, python3, curl and squashfs-tools on PATH.
#
# Positional: <arch: x86_64|aarch64> <output dir>
# Writes Turnout_{amd64,arm64}.deb, Turnout_{x86_64,aarch64}.rpm and
# Turnout_{amd64,aarch64}.AppImage, the asset names v0.8.0 published.
set -euo pipefail

if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" ]; then
  echo "refusing to package with signing credentials" >&2
  exit 1
fi
arch="$1"; out="$2"

# linuxdeploy pinned by commit, the build tauri-bundler 2.11.1 downloads.
LINUXDEPLOY_COMMIT=07333c6
LINUXDEPLOY_URL="https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-${LINUXDEPLOY_COMMIT}/linuxdeploy-${arch}.AppImage"
# Display libraries the host must provide: a bundled copy shadows the host's
# newer one and breaks its Vulkan driver.
HOST_LIBS=("libxcb*" "libwayland*")

# SHA-256 from the linuxdeploy-07333c6 release assets. With each pin, record
# the SquashFS offset and the .digest_md5 offset (readelf -SW).
case "$arch" in
  x86_64)
    deb_arch=amd64; appimage_arch=amd64
    sha256=36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62
    runtime_size=944632; digest_offset=932096 ;;
  aarch64)
    deb_arch=arm64; appimage_arch=aarch64
    sha256=556ab80baa98e600aa80f0dcedfb70bca0e1ce7e9f147fb345be3fcc3e91b2b1
    runtime_size=936456; digest_offset=923920 ;;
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
echo "$sha256  $linuxdeploy" | sha256sum --check - || { echo "linuxdeploy digest mismatch" >&2; exit 1; }
chmod +x "$linuxdeploy"
# Use the pinned type-2 runtime instead of appimagetool's rolling download.
# Clear the tool's .digest_md5 (16 bytes) and adjacent .upd_info (1024 bytes).
runtime="$work/runtime"
head -c "$runtime_size" "$linuxdeploy" > "$runtime"
dd if=/dev/zero of="$runtime" bs=1 seek="$digest_offset" count=$((16 + 1024)) conv=notrunc status=none
mkdir -p "$work/icon"
# linuxdeploy names the icon after the desktop file's Icon= entry.
cp "$crate/icons/icon.png" "$work/icon/turnout-tauri.png"
excludes=()
for lib in "${HOST_LIBS[@]}"; do excludes+=(--exclude-library "$lib"); done
image="$out/Turnout_${appimage_arch}.AppImage"
LDAI_OUTPUT="$image" LDAI_RUNTIME_FILE="$runtime" ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 \
  "$linuxdeploy" --appimage-extract-and-run \
  --appdir "$work/Turnout.AppDir" \
  --executable "$bin" \
  --desktop-file "$root/packaging/linux/Turnout.desktop" \
  --icon-file "$work/icon/turnout-tauri.png" \
  "${excludes[@]}" \
  --output appimage
chmod +x "$image"

# appimagetool fills in the image digest. Every other runtime byte must match.
after_digest=$((digest_offset + 16))
cmp -n "$digest_offset" "$runtime" "$image"
cmp -i "$after_digest" -n "$((runtime_size - after_digest))" "$runtime" "$image"

# Gate: no host display library inside the image. Never execute the output.
unsquashfs -offset "$runtime_size" -d "$work/squashfs-root" "$image" >/dev/null
bundled="$(cd "$work/squashfs-root" && find . \( -name 'libxcb*.so*' -o -name 'libwayland*.so*' \) -print)"
if [ -n "$bundled" ]; then
  echo "::error::the AppImage bundles host display libraries:"; echo "$bundled"; exit 1
fi
echo "::endgroup::"

restore
ls -l "$out"
