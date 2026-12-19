#!/usr/bin/env python3
"""Check a release's updater manifest (latest.json) against its assets.

Fails unless:
- the manifest has exactly the 15 platform keys in release_manifest.py, or
  exactly the --only subset of them (staged publishing, RELEASING.md);
- every URL names its key's asset, pinned to the tag (or --base-url);
- every asset is in the dist directory, with the right CPU for app bundles and AppImages;
- every signature verifies against the updater public key (minisign); and
- every signature's trusted comment ends in `version:<manifest version>`.

Usage:
  verify_release.py dist/latest.json --dist dist --config crates/turnout-app/tauri.conf.json --tag v1.0.0
Needs minisign on PATH.
"""
import argparse
import base64
import json
import re
import subprocess
import sys
import tarfile
import tempfile
from datetime import datetime
from pathlib import Path

from marker_grep import read_app_executable
from release_manifest import DEFAULT_REPO, PLATFORM_ASSETS, asset_url, release_base_url, selected_assets

SEMVER = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")


def pubkey_line(args: argparse.Namespace) -> str:
    """The minisign key line (RW...). tauri.conf.json stores base64 of the whole
    minisign public-key file, whose last line is the key."""
    encoded = args.pubkey
    if encoded is None:
        encoded = json.loads(args.config.read_text())["plugins"]["updater"]["pubkey"]
    return base64.b64decode(encoded).decode().strip().splitlines()[-1].strip()


def trusted_comment(signature_box: str) -> str:
    for line in signature_box.splitlines():
        if line.startswith("trusted comment: "):
            return line.removeprefix("trusted comment: ")
    return ""


def minisign_verifies(asset: Path, signature_box: str, pub: str) -> str | None:
    """None when the signature verifies, else minisign's complaint."""
    with tempfile.NamedTemporaryFile("w", suffix=".minisig", delete=False) as sig:
        sig.write(signature_box)
    try:
        result = subprocess.run(
            ["minisign", "-Vm", str(asset), "-P", pub, "-x", sig.name],
            capture_output=True,
            text=True,
            check=False,
        )
    finally:
        Path(sig.name).unlink()
    if result.returncode == 0:
        return None
    return (result.stderr or result.stdout).strip()


# Turnout ships thin Mach-O binaries and little-endian ELF64 AppImage runtimes.
MACH_CPU = {"x86_64": 0x01000007, "aarch64": 0x0100000C}
ELF_MACHINE = {"x86_64": 62, "aarch64": 183}


def matches_architecture(asset: Path, arch: str) -> bool:
    if asset.name.endswith(".app.tar.gz"):
        head = read_app_executable(asset, 8)
        return head == b"\xcf\xfa\xed\xfe" + MACH_CPU[arch].to_bytes(4, "little")
    if asset.name.endswith(".AppImage"):
        with asset.open("rb") as image:
            head = image.read(20)
        return head.startswith(b"\x7fELF\x02\x01") and head[18:20] == ELF_MACHINE[arch].to_bytes(2, "little")
    return True


def check_entry(key: str, entry: dict, version: str, base_url: str, dist: Path, pub: str) -> list[str]:
    asset_name = PLATFORM_ASSETS[key]
    errors = []
    if entry.get("url") != asset_url(base_url, asset_name):
        errors.append(f"{key}: url {entry.get('url')!r} is not {asset_url(base_url, asset_name)!r}")
    asset = dist / asset_name
    if not asset.is_file():
        return [*errors, f"{key}: asset {asset} is missing"]
    try:
        signature_box = base64.b64decode(entry.get("signature", ""), validate=True).decode()
    except ValueError as err:
        return [*errors, f"{key}: signature is not base64 text ({err})"]
    comment = trusted_comment(signature_box)
    if not comment.endswith(f"\tversion:{version}"):
        errors.append(f"{key}: signature is not bound to version {version}: {comment!r}")
    complaint = minisign_verifies(asset, signature_box, pub)
    if complaint is not None:
        return [*errors, f"{key}: signature does not verify for {asset_name}: {complaint}"]
    try:
        if not matches_architecture(asset, key.split("-")[1]):
            errors.append(f"{key}: wrong executable architecture in {asset_name}")
    except (OSError, RuntimeError, tarfile.TarError, EOFError) as err:
        errors.append(f"{key}: cannot read architecture of {asset_name}: {err}")
    return errors


def check_manifest(data: dict, args: argparse.Namespace) -> list[str]:
    errors = []
    version = data.get("version", "")
    if not SEMVER.match(version):
        errors.append(f"version {version!r} is not semver")
    if args.version and version != args.version:
        errors.append(f"version {version!r} is not the expected {args.version!r}")
    try:
        datetime.fromisoformat(data.get("pub_date", "").replace("Z", "+00:00"))
    except ValueError:
        errors.append(f"pub_date {data.get('pub_date')!r} is not RFC 3339")

    platforms = data.get("platforms", {})
    expected = selected_assets(args.only)
    missing = sorted(set(expected) - set(platforms))
    extra = sorted(set(platforms) - set(expected))
    if missing:
        errors.append(f"missing platform keys: {', '.join(missing)}")
    if extra:
        errors.append(f"unexpected platform keys: {', '.join(extra)}")

    base_url = release_base_url(args.repo, args.tag, args.base_url)
    pub = pubkey_line(args)
    for key in sorted(set(platforms) & set(expected)):
        errors += check_entry(key, platforms[key], version, base_url, args.dist, pub)
    return errors


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--dist", required=True, type=Path)
    key = parser.add_mutually_exclusive_group(required=True)
    key.add_argument("--pubkey", help="updater pubkey as tauri.conf.json stores it (base64)")
    key.add_argument("--config", type=Path, help="tauri.conf.json holding plugins.updater.pubkey")
    parser.add_argument("--version", help="the version the manifest must announce")
    parser.add_argument("--repo", default=DEFAULT_REPO)
    parser.add_argument("--only", help="the comma-separated platform keys the manifest must have")
    parser.add_argument("--tag", help="GitHub release tag, required without --base-url")
    parser.add_argument("--base-url", help="replaces the tag's GitHub download URL prefix")
    args = parser.parse_args()

    errors = check_manifest(json.loads(args.manifest.read_text()), args)
    if errors:
        print(f"{args.manifest}: {len(errors)} problem(s)", file=sys.stderr)
        for error in errors:
            print(f"  {error}", file=sys.stderr)
        sys.exit(1)
    print(f"{args.manifest}: {len(selected_assets(args.only))} platforms verified")


if __name__ == "__main__":
    main()
