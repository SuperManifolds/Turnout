#!/usr/bin/env bash
# Sign every updater artifact in a directory for the Tauri updater and verify
# every signature against the updater public key.
#
# Artifacts that already have a .sig (tauri bundle signs macOS and Windows) are
# only verified. Each signature binds the app version in its trusted comment
# (`version:<version>`), which this script checks too.
#
# Positional: <dir> <version>
# Environment:
#   TAURI_SIGNING_PRIVATE_KEY / _PASSWORD  read by `tauri signer sign`
#   UPDATER_PUBKEY   the updater pubkey as tauri.conf.json stores it (base64)
#   TAURI            the tauri CLI to run (default: the pinned packaging/cli copy)
# Needs minisign on PATH.
set -euo pipefail

dir="$1"; version="$2"
: "${UPDATER_PUBKEY:?}"
# Keep the key out of the environment of the verifier and shell utilities.
export -n TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
root="$(cd "$(dirname "$0")/../.." && pwd)"
tauri="${TAURI:-$root/packaging/cli/node_modules/.bin/tauri}"
pub_line="$(printf '%s' "$UPDATER_PUBKEY" | base64 -d | tail -n 1)"

shopt -s nullglob
artifacts=("$dir"/*.app.tar.gz "$dir"/*_setup.exe "$dir"/*.msi "$dir"/*.AppImage "$dir"/*.deb "$dir"/*.rpm)
[ "${#artifacts[@]}" -gt 0 ] || { echo "no updater artifacts in $dir" >&2; exit 1; }

for artifact in "${artifacts[@]}"; do
  if [ ! -f "$artifact.sig" ]; then
    TAURI_SIGNING_PRIVATE_KEY="${TAURI_SIGNING_PRIVATE_KEY:?}" \
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" \
      "$tauri" signer sign --app-version "$version" "$artifact" >/dev/null
  fi
  [ -s "$artifact.sig" ] || { echo "::error::no signature for $artifact"; exit 1; }

  minisig="$(mktemp)"
  base64 -d < "$artifact.sig" > "$minisig"
  minisign -Vm "$artifact" -P "$pub_line" -x "$minisig" >/dev/null
  trusted="$(sed -n 's/^trusted comment: //p' "$minisig")"
  rm -f "$minisig"
  case "$trusted" in
    *"	version:$version") ;;
    *) echo "::error::$artifact is signed for another version: $trusted"; exit 1 ;;
  esac
  echo "signed for $version and verified: $(basename "$artifact")"
done
