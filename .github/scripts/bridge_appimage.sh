#!/usr/bin/env bash
# Bridge test for the AppImage: the v0.8.0 updater (the probe) must replace the
# v0.8.0 AppImage at its path with the candidate.
#
# The probe binary runs with APPIMAGE pointing at the installed v0.8.0 AppImage,
# which is how the AppImage runtime starts v0.8.0 and where its updater writes.
# The candidate then runs through the FUSE mount (libfuse2) and through
# extract-and-run.
#
# Run on the host runner, under an X server (DISPLAY set), with the candidate's
# latest.json served on 127.0.0.1:8787 and the probe's runtime libraries
# (WebKitGTK 4.1, GTK 3, libfuse2) installed.
#
# Positional: <v0.8.0 AppImage> <candidate AppImage> <probe binary, marker
#             patched for appimage> <settings.json fixture> <version>
set -euo pipefail

old="$1"; new="$2"; probe="$3"; fixture="$4"; version="$5"
app="$HOME/Applications/Turnout.AppImage"
data_dir="$HOME/.local/share/io.sorlie.turnout"
log="$(mktemp)"

fail() { echo "::error::AppImage bridge: $*"; exit 1; }

mkdir -p "$(dirname "$app")" "$data_dir"
install -m 755 "$old" "$app"
cp "$fixture" "$data_dir/settings.json"
settings_before="$(sha256sum < "$data_dir/settings.json")"

echo "::group::probe"
APPIMAGE="$app" PROBE_LOG="$log" timeout 300 "$probe" || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"

[ -x "$app" ] || fail "$app is gone or lost its executable bit"
cmp -s "$app" "$new" || fail "$app is not the candidate AppImage"
reported="$("$app" --version)"
[ "$reported" = "$version" ] || fail "--version through FUSE printed '$reported', expected '$version'"
reported="$(APPIMAGE_EXTRACT_AND_RUN=1 "$app" --version)"
[ "$reported" = "$version" ] || fail "--version with extract-and-run printed '$reported'"
bundle="$("$app")"
[[ "$bundle" == *"(appimage)" ]] || fail "the installed binary reports '$bundle', expected bundle appimage"

[ "$(sha256sum < "$data_dir/settings.json")" = "$settings_before" ] || fail "settings.json changed"
echo "AppImage bridge passed: v0.8.0 -> $version at $app, settings.json unchanged"
