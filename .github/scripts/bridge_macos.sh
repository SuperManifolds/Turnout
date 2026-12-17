#!/usr/bin/env bash
# Bridge test for the macOS app bundle: the v0.8.0 updater (the probe) must
# replace an installed v0.8.0 Turnout.app with the candidate.
#
# The v0.8.0 bundle is unpacked into ~/Applications and its binary swapped for
# the probe, so the updater sees the real install layout. Run with the
# candidate's latest.json served on 127.0.0.1:8787.
#
# Positional: <v0.8.0 .app.tar.gz> <probe binary> <settings.json fixture> <version>
# Environment: SIGNED=1 also checks the code signature, notarization and staple.
set -euo pipefail

old="$1"; probe="$2"; fixture="$3"; version="$4"
apps="$HOME/Applications"
app="$apps/Turnout.app"
bin="$app/Contents/MacOS/turnout-tauri"
data_dir="$HOME/Library/Application Support/io.sorlie.turnout"
log="$(mktemp)"
probe_timeout=300

fail() { echo "::error::macOS bridge: $*"; exit 1; }

mkdir -p "$apps" "$data_dir"
rm -rf "$app"
tar -xzf "$old" -C "$apps"
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")" = 0.8.0 ] \
  || fail "$old is not v0.8.0"
cp "$probe" "$bin"
chmod 755 "$bin"
cp "$fixture" "$data_dir/settings.json"
settings_before="$(shasum -a 256 < "$data_dir/settings.json")"

echo "::group::probe"
PROBE_LOG="$log" "$bin" &
probe_pid=$!
for _ in $(seq "$probe_timeout"); do
  kill -0 "$probe_pid" 2>/dev/null || break
  sleep 1
done
kill "$probe_pid" 2>/dev/null || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"

[ -x "$bin" ] || fail "$bin is missing after the update"
plist="$app/Contents/Info.plist"
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" = "$version" ] \
  || fail "Info.plist doesn't announce $version"
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")" = io.sorlie.turnout ] \
  || fail "the bundle identifier changed"
reported="$("$bin" --version)"
[ "$reported" = "$version" ] || fail "--version printed '$reported', expected '$version'"
bundle="$("$bin")"
[[ "$bundle" == *"(app)" ]] || fail "the installed binary reports '$bundle', expected bundle app"

if [ "${SIGNED:-0}" = 1 ]; then
  codesign --verify --deep --strict --verbose=2 "$app"
  spctl -a -t exec -vv "$app"
  xcrun stapler validate "$app"
fi

[ "$(shasum -a 256 < "$data_dir/settings.json")" = "$settings_before" ] || fail "settings.json changed"
echo "macOS bridge passed: v0.8.0 -> $version at $app, settings.json unchanged"
