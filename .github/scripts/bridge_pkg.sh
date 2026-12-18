#!/usr/bin/env bash
# Bridge tests for deb and rpm, run inside a clean ubuntu:22.04 or fedora
# container that only ever installs Turnout v0.8.0's package.
#
# Backward bridge: the v0.8.0 updater (the probe) must install the candidate
# package in place over v0.8.0 and a store seeded from the v0.8.0 fixture.
# Forward bridge (deb): the installed candidate, swapped for its test-support
# build, must update itself to build N+1 through the GPUI updater and restart.
#
# rpm stops after the package checks. Turnout's Linux binaries are built on
# Ubuntu 22.04 and link its ICU 70, libjpeg 8 and libuv, which Fedora doesn't
# ship, so neither v0.8.0 nor the candidate starts on Fedora. The script prints
# the libraries `ldd` can't find as the evidence.
#
# The host serves the candidate's latest.json on 127.0.0.1:8787 and N+1's on
# 127.0.0.1:8788 (the container shares the host network) and runs an X server
# whose socket is mounted at /tmp/.X11-unix.
#
# Positional: <deb|rpm> <v0.8.0 package> <candidate package> <probe binary,
#             marker patched for the format> <settings.json fixture> <version>
# Environment (deb):
#   TILE_URLS          fixture_urls.py output: the tiles to fetch after each update
#   SKIP_ORM=1         skip the ORM tile on a runner where mbgl has no GPU device
#   FORWARD_BIN        the candidate's test-support build, marker patched for deb
#   FORWARD_ENDPOINT   the loopback latest.json announcing N+1
#   FORWARD_PUBKEY     the key N+1 is signed with
#   NEXT_VERSION       N+1's version
set -euo pipefail

kind="$1"; old="$2"; new="$3"; probe="$4"; fixture="$5"; version="$6"
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source-path=SCRIPTDIR source=bridge_lib.sh
source "$here/bridge_lib.sh"

[ -f /.dockerenv ] && [ "${TURNOUT_DISPOSABLE_BRIDGE:-}" = 1 ] \
  || fail "run only in a fresh disposable Docker container with TURNOUT_DISPOSABLE_BRIDGE=1"

bin=/usr/bin/turnout-tauri
data_dir="$HOME/.local/share/io.sorlie.turnout"
store="$data_dir/settings.json"
log=/tmp/probe.log
app_log=/tmp/app.log
# '~' sorts a pre-release before its release in both dpkg and rpm.
pkg_version="${version//-/\~}"
# Libraries v0.8.0's own binary links that its package doesn't declare. Every
# desktop that runs v0.8.0 has them; the clean container gets them here, so the
# baseline is a v0.8.0 install that starts.
V080_RUNTIME_DEB=(libcurl4 libuv1)
# Libraries an Ubuntu desktop session has that a container doesn't: GPUI's X11
# backend links libxkbcommon-x11, which GNOME's mutter and Qt depend on. A
# desktop without it can't take the update (RELEASING.md, known limits).
DESKTOP_BASELINE_DEB=(libxkbcommon-x11-0 libxcb-xkb1)
# What a desktop has and a container doesn't: a Vulkan driver (lavapipe here)
# for the GPUI window and the ORM renderer. The test tools come along.
DESKTOP_DEB=(libvulkan1 mesa-vulkan-drivers curl python3)
# The package manager owns the binary; the marker the packager patched in.
case "$kind" in
  deb) marker=__TAURI_BUNDLE_TYPE_VAR_DEB; kind_name=Deb ;;
  rpm) marker=__TAURI_BUNDLE_TYPE_VAR_RPM; kind_name=Rpm ;;
  *) fail "unknown kind" ;;
esac

echo "::group::install v0.8.0"
case "$kind" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    # Every desktop has a CA store, and the updater's HTTP client refuses to
    # start without one. The base image has none.
    apt-get install -y -qq ca-certificates >/dev/null
    apt-get install -y -qq "$old" >/dev/null
    apt-get install -y -qq "${V080_RUNTIME_DEB[@]}" "${DESKTOP_BASELINE_DEB[@]}" >/dev/null
    dpkg-query -W -f '${Package} ${Version}\n' turnout
    missing="$(ldd "$bin" | grep 'not found' || true)"
    [ -z "$missing" ] || fail "v0.8.0 can't start here: $missing"
    ;;
  rpm)
    dnf install -y -q "$old"
    rpm -q turnout
    echo "libraries v0.8.0 needs that Fedora doesn't have:"
    ldd "$bin" | grep 'not found' || true
    ;;
esac
echo "::endgroup::"

# The updater installs with `pkexec`, then a zenity prompt, then `sudo`. The
# container runs as root without any of them, so `sudo` runs the command as is.
if ! command -v sudo >/dev/null; then
  printf '#!/bin/sh\nexec "$@"\n' > /usr/local/bin/sudo
  chmod +x /usr/local/bin/sudo
fi

# dpkg -i and rpm -U don't resolve dependencies, so the candidate may only need
# what a v0.8.0 install already has.
echo "::group::candidate dependencies"
case "$kind" in
  deb)
    dpkg-deb -f "$new" Depends
    missing="$(apt-get install -s "$new" | grep '^Inst ' | grep -v '^Inst turnout ' || true)"
    [ -z "$missing" ] || fail "the candidate needs packages v0.8.0 didn't install: $missing"
    apt-get install -y -qq "${DESKTOP_DEB[@]}" >/dev/null
    ;;
  rpm)
    rpm -qpR "$new"
    rpm -U --test "$new" || fail "the candidate's requirements aren't met by v0.8.0's"
    ;;
esac
echo "::endgroup::"

mkdir -p "$data_dir"
cp "$fixture" "$store"
settings_before="$(sha256sum < "$store")"

install -m 755 "$probe" "$bin"
echo "::group::probe"
rm -f "$log"
# The probe restarts into the installed candidate, which inherits its output.
PROBE_LOG="$log" timeout 300 "$bin" > "$app_log" 2>&1 || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"

case "$kind" in
  deb) owner="$(dpkg -S "$bin" | cut -d: -f1)" ;;
  rpm) owner="$(rpm -qf --qf '%{NAME}\n' "$bin")" ;;
esac
[ "$owner" = turnout ] || fail "$bin is not the turnout package's binary (owner: $owner)"
[ "$kind" = rpm ] || check_version "$bin" "$version"
[ "$(markers_of "$bin")" = "$marker" ] || fail "$bin carries $(markers_of "$bin"), expected $marker"

case "$kind" in
  deb)
    installed="$(dpkg-query -W -f '${Version}' turnout)"
    [ "$installed" = "$pkg_version" ] || fail "dpkg has turnout $installed, expected $pkg_version"
    [ ! -e /usr/lib/Turnout/gstreamer-1.0 ] || fail "v0.8.0's GStreamer plugin is still installed"
    ;;
  rpm)
    installed="$(rpm -q --qf '%{VERSION}\n' turnout)"
    [ "$installed" = "$pkg_version" ] || fail "rpm has turnout '$installed', expected exactly one $pkg_version"
    echo "libraries the candidate needs that Fedora doesn't have:"
    ldd "$bin" | grep 'not found' || true
    [ "$(sha256sum < "$store")" = "$settings_before" ] || fail "settings.json changed"
    echo "rpm bridge passed: v0.8.0 -> $version at $bin, settings.json unchanged (the binary can't start on Fedora)"
    exit 0
    ;;
esac

echo "::group::relaunched $version"
wait_instance "$START_TIMEOUT" || { cat "$app_log"; fail "the candidate didn't start after the update"; }
relaunched="$INSTANCE"
check_exe "$relaunched" "$bin"
grep -q "Turnout $version ($kind_name)" "$app_log" || { cat "$app_log"; fail "the relaunched app didn't log Turnout $version ($kind_name)"; }
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" "$fixture" "$store" --launched
echo "::endgroup::"
echo "$kind backward bridge passed: v0.8.0 -> $version at $bin, relaunched as pid $relaunched"

echo "::group::forward: $version -> $NEXT_VERSION"
# The GPUI updater installs with `pkexec` only. The container has no polkit
# agent, so `pkexec` runs the command as is: the user approves the prompt.
printf '#!/bin/sh\nexec "$@"\n' > /usr/local/bin/pkexec
chmod +x /usr/local/bin/pkexec
stop_instance "$relaunched"
cp "$store" /tmp/store-before-forward.json
install -m 755 "$FORWARD_BIN" "$bin"
run_forward_update "$bin" "$FORWARD_ENDPOINT" "$FORWARD_PUBKEY" /tmp/forward.log
check_exe "$INSTANCE" "$bin"
check_version "$bin" "$NEXT_VERSION"
installed="$(dpkg-query -W -f '${Version}' turnout)"
[ "$installed" = "${NEXT_VERSION//-/\~}" ] || fail "dpkg has turnout $installed, expected ${NEXT_VERSION//-/\~}"
[ "$(markers_of "$bin")" = "$marker" ] || fail "$bin carries $(markers_of "$bin") after the update"
check_tiles "$TILE_URLS"
python3 "$here/store_intact.py" /tmp/store-before-forward.json "$store" --launched
echo "::endgroup::"
echo "$kind forward bridge passed: $version -> $NEXT_VERSION at $bin, running as pid $INSTANCE"
