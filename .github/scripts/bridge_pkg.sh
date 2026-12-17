#!/usr/bin/env bash
# Bridge test for deb and rpm, run inside a clean ubuntu:22.04 or fedora
# container that only ever installs Turnout v0.8.0's package: the v0.8.0
# updater (the probe) must install the candidate package in place.
#
# The host serves the candidate's latest.json on 127.0.0.1:8787 (the container
# shares the host network) and runs an X server whose socket is mounted at
# /tmp/.X11-unix, so the container installs nothing but Turnout packages.
#
# Positional: <deb|rpm> <v0.8.0 package> <candidate package> <probe binary,
#             marker patched for the format> <settings.json fixture> <version>
set -euo pipefail

kind="$1"; old="$2"; new="$3"; probe="$4"; fixture="$5"; version="$6"
bin=/usr/bin/turnout-tauri
data_dir="$HOME/.local/share/io.sorlie.turnout"
log=/tmp/probe.log
# '~' sorts a pre-release before its release in both dpkg and rpm.
pkg_version="${version//-/\~}"

fail() { echo "::error::$kind bridge: $*"; exit 1; }

echo "::group::install v0.8.0"
case "$kind" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    # Every desktop has a CA store, and the updater's HTTP client refuses to
    # start without one. The base image has none.
    apt-get install -y -qq ca-certificates >/dev/null
    apt-get install -y -qq "$old" >/dev/null
    dpkg-query -W -f '${Package} ${Version}\n' turnout
    ;;
  rpm)
    dnf install -y -q "$old"
    rpm -q turnout
    ;;
  *) fail "unknown kind" ;;
esac
echo "::endgroup::"

# The updater installs with `pkexec`, then a zenity prompt, then `sudo`. The
# container runs as root without any of them, so `sudo` runs the command as is.
if ! command -v sudo >/dev/null; then
  printf '#!/bin/sh\nexec "$@"\n' > /usr/local/bin/sudo
  chmod +x /usr/local/bin/sudo
fi

# dpkg -i and rpm -U don't resolve dependencies, so the candidate may only need
# what v0.8.0's dependencies already installed.
echo "::group::candidate dependencies"
case "$kind" in
  deb)
    dpkg-deb -f "$new" Depends
    missing="$(apt-get install -s "$new" | grep '^Inst ' | grep -v '^Inst turnout ' || true)"
    [ -z "$missing" ] || fail "the candidate needs packages v0.8.0 didn't install: $missing"
    ;;
  rpm)
    rpm -qpR "$new"
    rpm -U --test "$new" || fail "the candidate's requirements aren't met by v0.8.0's"
    ;;
esac
echo "::endgroup::"

mkdir -p "$data_dir"
cp "$fixture" "$data_dir/settings.json"
settings_before="$(sha256sum < "$data_dir/settings.json")"

install -m 755 "$probe" "$bin"
echo "::group::probe"
rm -f "$log"
PROBE_LOG="$log" timeout 300 "$bin" || true
cat "$log"
echo "::endgroup::"
grep -q "^probe: installed $version$" "$log" || fail "the probe didn't install $version"

case "$kind" in
  deb) owner="$(dpkg -S "$bin" | cut -d: -f1)" ;;
  rpm) owner="$(rpm -qf --qf '%{NAME}\n' "$bin")" ;;
esac
[ "$owner" = turnout ] || fail "$bin is not the turnout package's binary (owner: $owner)"
reported="$("$bin" --version)"
[ "$reported" = "$version" ] || fail "--version printed '$reported', expected '$version'"
bundle="$("$bin")"
[[ "$bundle" == *"($kind)" ]] || fail "the installed binary reports '$bundle', expected bundle $kind"

case "$kind" in
  deb)
    installed="$(dpkg-query -W -f '${Version}' turnout)"
    [ "$installed" = "$pkg_version" ] || fail "dpkg has turnout $installed, expected $pkg_version"
    [ ! -e /usr/lib/Turnout/gstreamer-1.0 ] || fail "v0.8.0's GStreamer plugin is still installed"
    ;;
  rpm)
    installed="$(rpm -q --qf '%{VERSION}\n' turnout)"
    [ "$installed" = "$pkg_version" ] || fail "rpm has turnout '$installed', expected exactly one $pkg_version"
    ;;
esac

[ "$(sha256sum < "$data_dir/settings.json")" = "$settings_before" ] || fail "settings.json changed"
echo "$kind bridge passed: v0.8.0 -> $version at $bin, settings.json unchanged"
