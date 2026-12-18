#!/usr/bin/env bash
# Bundle the Windows installers (NSIS and MSI) from the built release binary and
# copy them, with their updater signatures, under v0.8.0's asset names.
#
# WiX needs a numeric ProductVersion: a pre-release X.Y.Z-label.N becomes
# X.Y.Z.N. Windows Installer compares only X.Y.Z, so it upgrades 0.8.x; Tauri's
# WiX template allows downgrades, so N to N+1 of the same X.Y.Z upgrades too.
#
# Run from the repo root after `cargo build --release --locked -p turnout-app`,
# with TAURI (the pinned tauri CLI) and TAURI_SIGNING_PRIVATE_KEY(_PASSWORD) set.
# UPDATER_ARTIFACTS=0 bundles without updater signatures and needs no key (the
# nightly).
# Positional: <version, as in Cargo.toml> <output dir>
set -euo pipefail

version="$1"; out="$2"
signed="${UPDATER_ARTIFACTS:-1}"
root="$(pwd)"
args=(--bundles "nsis,msi")
config=()
if [ "$signed" = 0 ]; then
  config+=('"createUpdaterArtifacts":false')
fi
if [[ "$version" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-[A-Za-z]+\.([0-9]+)$ ]]; then
  config+=("\"windows\":{\"wix\":{\"version\":\"${BASH_REMATCH[1]}.${BASH_REMATCH[2]}\"}}")
fi
if [ "${#config[@]}" -gt 0 ]; then
  args+=(--config "{\"bundle\":{$(IFS=,; echo "${config[*]}")}}")
fi
bundle="$root/target/release/bundle"
# Earlier bundles of another version stay in the bundle dir; start clean.
rm -rf "$bundle/nsis" "$bundle/msi"
(cd crates/turnout-app && "$TAURI" bundle "${args[@]}")
mkdir -p "$out"
cp "$bundle"/nsis/*-setup.exe "$out/Turnout_x64_setup.exe"
cp "$bundle"/msi/*.msi "$out/Turnout_x64.msi"
if [ "$signed" != 0 ]; then
  cp "$bundle"/nsis/*-setup.exe.sig "$out/Turnout_x64_setup.exe.sig"
  cp "$bundle"/msi/*.msi.sig "$out/Turnout_x64.msi.sig"
fi
