#!/usr/bin/env bash
# Bridge tests for the macOS app bundle.
#
# Backward bridge: the v0.8.0 updater (the probe) must replace an installed
# v0.8.0 Turnout.app with the candidate and restart into it, over a store
# seeded from the v0.8.0 fixture. The v0.8.0 bundle is unpacked into
# ~/Applications and its binary swapped for the probe, so the updater sees the
# real install layout.
# Forward bridge: the installed candidate, its binary swapped for its
# test-support build, must update the bundle to build N+1 through the GPUI
# updater and restart into it.
#
# Run with the candidate's latest.json served on 127.0.0.1:8787 and N+1's on
# 127.0.0.1:8788.
#
# Positional: <v0.8.0 .app.tar.gz> <probe binary> <settings.json fixture> <version>
# Environment: SIGNED=1 also checks the candidate's code signature, notarization
#   and staple. TILE_URLS, SKIP_ORM, FORWARD_BIN, FORWARD_ENDPOINT,
#   FORWARD_PUBKEY and NEXT_VERSION as in bridge_pkg.sh.
set -euo pipefail

old="$1"; probe="$2"; fixture="$3"; version="$4"
kind=macOS
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source-path=SCRIPTDIR source=bridge_lib.sh
source "$here/bridge_lib.sh"
bridge_home

apps="$HOME/Applications"
app="$apps/Turnout.app"
bin="$app/Contents/MacOS/turnout-tauri"
plist="$app/Contents/Info.plist"
data_dir="$HOME/Library/Application Support/io.sorlie.turnout"
store="$data_dir/settings.json"
log="$work/probe.log"
app_log="$work/app.log"
probe_timeout=300

plist_value() { /usr/libexec/PlistBuddy -c "Print :$1" "$plist"; }

# The bundle at $app announces version $1 and runs it.
check_installed() {
  [ -x "$bin" ] || fail "$bin is missing after the update"
  [ "$(plist_value CFBundleShortVersionString)" = "$1" ] || fail "Info.plist doesn't announce $1"
  [ "$(plist_value CFBundleIdentifier)" = io.sorlie.turnout ] || fail "the bundle identifier changed"
  check_version "$bin" "$1"
}

mkdir -p "$apps" "$data_dir"
tar -xzf "$old" -C "$apps"
[ "$(plist_value CFBundleShortVersionString)" = 0.8.0 ] || fail "$old is not v0.8.0"
cp "$probe" "$bin"
chmod 755 "$bin"
cp "$fixture" "$store"

[ -z "$(instance_pid)" ] || fail "quit the running Turnout before starting the bridge"
echo "::group::probe"
PROBE_LOG="$log" "$bin" > "$app_log" 2>&1 &
probe_pid=$!
for _ in $(seq "$probe_timeout"); do
  kill -0 "$probe_pid" 2>/dev/null || break
  sleep 1
done
kill "$probe_pid" 2>/dev/null || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"
check_installed "$version"

if [ "${SIGNED:-0}" = 1 ]; then
  codesign --verify --deep --strict --verbose=2 "$app"
  spctl -a -t exec -vv "$app"
  xcrun stapler validate "$app"
fi

echo "::group::relaunched $version"
wait_instance "$START_TIMEOUT" || { cat "$app_log"; fail "the candidate didn't start after the update"; }
relaunched="$INSTANCE"
check_exe "$relaunched" "$bin"
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" "$fixture" "$store" --launched
echo "::endgroup::"
echo "macOS backward bridge passed: v0.8.0 -> $version at $app, relaunched as pid $relaunched"

echo "::group::forward: $version -> $NEXT_VERSION"
stop_instance "$relaunched"
cp "$store" "$work/store-before-forward.json"
cp "$FORWARD_BIN" "$bin"
chmod 755 "$bin"
run_forward_update "$bin" "$FORWARD_ENDPOINT" "$FORWARD_PUBKEY" "$work/forward.log"
check_exe "$INSTANCE" "$bin"
check_installed "$NEXT_VERSION"
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" "$work/store-before-forward.json" "$store" --launched
stop_instance "$INSTANCE"
echo "::endgroup::"
echo "macOS forward bridge passed: $version -> $NEXT_VERSION at $app"
