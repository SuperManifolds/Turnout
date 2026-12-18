#!/usr/bin/env bash
# Bridge tests for the AppImage.
#
# Backward bridge: the v0.8.0 updater (the probe) must replace the v0.8.0
# AppImage at its path with the candidate and restart into it, over a store
# seeded from the v0.8.0 fixture. The probe binary runs with APPIMAGE pointing
# at the installed v0.8.0 AppImage, which is how the AppImage runtime starts
# v0.8.0 and where its updater writes.
# Forward bridge: the candidate's test-support build, run the same way, must
# update the AppImage to build N+1 through the GPUI updater and restart into it.
#
# Run on the host runner, under an X server (DISPLAY set), with the candidate's
# latest.json served on 127.0.0.1:8787, N+1's on 127.0.0.1:8788, and the probe's
# runtime libraries (WebKitGTK 4.1, GTK 3, libfuse2) and a Vulkan driver installed.
#
# Positional: <v0.8.0 AppImage> <candidate AppImage> <probe binary, marker
#             patched for appimage> <settings.json fixture> <version>
# Environment: TILE_URLS, SKIP_ORM, FORWARD_BIN (marker patched for appimage),
#   FORWARD_ENDPOINT, FORWARD_PUBKEY, NEXT_VERSION, NEXT_APPIMAGE (N+1's AppImage),
#   as in bridge_pkg.sh.
set -euo pipefail

old="$1"; new="$2"; probe="$3"; fixture="$4"; version="$5"
kind=AppImage
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source-path=SCRIPTDIR source=bridge_lib.sh
source "$here/bridge_lib.sh"
bridge_home

app="$HOME/Applications/Turnout.AppImage"
data_dir="$XDG_DATA_HOME/io.sorlie.turnout"
store="$data_dir/settings.json"
log="$work/probe.log"
app_log="$work/app.log"
marker=__TAURI_BUNDLE_TYPE_VAR_APP

# Fails unless pid $1 runs the app binary from an AppImage FUSE mount.
check_mounted() {
  local exe
  exe="$(exe_of "$1")"
  [[ "$exe" == /tmp/.mount_*/usr/bin/turnout-tauri ]] || fail "pid $1 runs $exe, not the AppImage"
  grep -Fzxq "APPIMAGE=$app" "/proc/$1/environ" || fail "pid $1 is not running $app"
}

# Fails unless the binary inside the AppImage at $1 carries the AppImage marker.
check_marker() {
  rm -rf "$work/squashfs-root"
  (cd "$work" && "$1" --appimage-extract usr/bin/turnout-tauri >/dev/null)
  [ "$(markers_of "$work/squashfs-root/usr/bin/turnout-tauri")" = "$marker" ] \
    || fail "the AppImage's binary doesn't carry $marker"
}

# Version through FUSE and through extract-and-run, the executable bit, the marker.
check_installed() {
  local expected="$1" reported
  [ -x "$app" ] || fail "$app is gone or lost its executable bit"
  check_version "$app" "$expected"
  reported="$(APPIMAGE_EXTRACT_AND_RUN=1 "$app" --version)"
  [ "$reported" = "$expected" ] || fail "--version with extract-and-run printed '$reported'"
  check_marker "$app"
}

mkdir -p "$(dirname "$app")" "$data_dir"
install -m 755 "$old" "$app"
cp "$fixture" "$store"

[ -z "$(instance_pid)" ] || fail "quit the running Turnout before starting the bridge"
echo "::group::probe"
# The probe restarts into $APPIMAGE, which inherits its output.
APPIMAGE="$app" PROBE_LOG="$log" timeout 300 "$probe" > "$app_log" 2>&1 || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"
cmp -s "$app" "$new" || fail "$app is not the candidate AppImage"
check_installed "$version"

echo "::group::relaunched $version"
wait_instance "$START_TIMEOUT" || { cat "$app_log"; fail "the candidate didn't start after the update"; }
relaunched="$INSTANCE"
check_mounted "$relaunched"
grep -q "Turnout $version (AppImage)" "$app_log" || { cat "$app_log"; fail "the relaunched app didn't log Turnout $version (AppImage)"; }
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" "$fixture" "$store" --launched
echo "::endgroup::"
echo "AppImage backward bridge passed: v0.8.0 -> $version at $app, relaunched as pid $relaunched"

echo "::group::forward: $version -> $NEXT_VERSION"
stop_instance "$relaunched"
cp "$store" "$work/store-before-forward.json"
export APPIMAGE="$app"
run_forward_update "$FORWARD_BIN" "$FORWARD_ENDPOINT" "$FORWARD_PUBKEY" "$work/forward.log"
unset APPIMAGE
check_mounted "$INSTANCE"
cmp -s "$app" "$NEXT_APPIMAGE" || fail "$app is not N+1's AppImage"
check_installed "$NEXT_VERSION"
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" "$work/store-before-forward.json" "$store" --launched
stop_instance "$INSTANCE"
echo "::endgroup::"
echo "AppImage forward bridge passed: $version -> $NEXT_VERSION at $app"
