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
# Positional: <version, as in Cargo.toml> <output dir>
set -euo pipefail

version="$1"; out="$2"
root="$(pwd)"
args=(--bundles "nsis,msi")
if [[ "$version" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-[A-Za-z]+\.([0-9]+)$ ]]; then
  args+=(--config "{\"bundle\":{\"windows\":{\"wix\":{\"version\":\"${BASH_REMATCH[1]}.${BASH_REMATCH[2]}\"}}}}")
fi
bundle="$root/target/release/bundle"
# Earlier bundles of another version stay in the bundle dir; start clean.
rm -rf "$bundle/nsis" "$bundle/msi"
(cd crates/turnout-app && "$TAURI" bundle "${args[@]}")
mkdir -p "$out"
cp "$bundle"/nsis/*-setup.exe "$out/Turnout_x64_setup.exe"
cp "$bundle"/nsis/*-setup.exe.sig "$out/Turnout_x64_setup.exe.sig"
cp "$bundle"/msi/*.msi "$out/Turnout_x64.msi"
cp "$bundle"/msi/*.msi.sig "$out/Turnout_x64.msi.sig"
