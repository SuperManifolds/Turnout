#!/usr/bin/env python3
"""Set turnout-app's version in its Cargo.toml and in Cargo.lock.

The release pipeline builds the candidate at the version the tag names, then
build N+1 for the forward-bridge test by setting the next version and building
again, which recompiles only turnout-app. Run from the repo root.

Usage: set_app_version.py <version>
"""
import re
import sys
from pathlib import Path

MANIFEST = Path("crates/turnout-app/Cargo.toml")
LOCKFILE = Path("Cargo.lock")
PACKAGE_VERSION = re.compile(r'^version = "[^"]*"$', re.MULTILINE)
LOCK_ENTRY = re.compile(r'(\[\[package\]\]\nname = "turnout-app"\nversion = )"[^"]*"')


def replace_once(pattern: re.Pattern, replacement: str, text: str, path: Path) -> str:
    updated, count = pattern.subn(replacement, text, count=1)
    if count != 1:
        raise SystemExit(f"no turnout-app version in {path}")
    return updated


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    version = sys.argv[1]
    MANIFEST.write_text(replace_once(PACKAGE_VERSION, f'version = "{version}"', MANIFEST.read_text(), MANIFEST))
    LOCKFILE.write_text(replace_once(LOCK_ENTRY, rf'\g<1>"{version}"', LOCKFILE.read_text(), LOCKFILE))
    print(f"turnout-app is now {version}")


if __name__ == "__main__":
    main()
