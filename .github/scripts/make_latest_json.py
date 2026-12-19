#!/usr/bin/env python3
"""Write the updater manifest (latest.json) for a release.

Reads each asset's signature from `<dist>/<asset>.sig` and writes the 15
platform keys in release_manifest.py, with download URLs pinned to the tag.
--base-url replaces the GitHub tag URL with a versioned asset directory or the
bridge test's loopback server. --only writes a subset of the keys, for staged
publishing (RELEASING.md).

Usage: make_latest_json.py --version 1.0.0 --tag v1.0.0 --dist dist -o dist/latest.json
       make_latest_json.py ... --only darwin-aarch64,darwin-aarch64-app
"""
import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

from release_manifest import DEFAULT_REPO, asset_url, release_base_url, selected_assets


def read_signature(dist: Path, asset: str) -> str:
    sig = dist / f"{asset}.sig"
    if not (dist / asset).is_file():
        raise SystemExit(f"missing asset {dist / asset}")
    if not sig.is_file():
        raise SystemExit(f"missing signature {sig}")
    return sig.read_text().strip()


def pub_date() -> str:
    now = datetime.now(timezone.utc)
    return now.isoformat(timespec="milliseconds").replace("+00:00", "Z")


def manifest(version: str, notes: str, base_url: str, dist: Path, assets: dict[str, str]) -> dict:
    platforms = {
        key: {
            "signature": read_signature(dist, asset),
            "url": asset_url(base_url, asset),
        }
        for key, asset in assets.items()
    }
    return {"version": version, "notes": notes, "pub_date": pub_date(), "platforms": platforms}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True)
    parser.add_argument("--tag", help="GitHub release tag, required without --base-url")
    parser.add_argument("--repo", default=DEFAULT_REPO)
    parser.add_argument("--dist", required=True, type=Path)
    parser.add_argument("--notes", default="")
    parser.add_argument("--base-url", help="replaces the tag's GitHub download URL prefix")
    parser.add_argument("--only", help="comma-separated platform keys to write instead of all 15")
    parser.add_argument("-o", "--output", type=Path)
    args = parser.parse_args()

    base_url = release_base_url(args.repo, args.tag, args.base_url)
    assets = selected_assets(args.only)
    text = json.dumps(manifest(args.version, args.notes, base_url, args.dist, assets), indent=2) + "\n"
    if args.output:
        args.output.write_text(text)
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
