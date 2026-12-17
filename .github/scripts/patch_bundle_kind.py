#!/usr/bin/env python3
"""Patch the bundle-type marker in a Turnout binary, as `tauri bundle` does.

The binary carries the 27-byte token `__TAURI_BUNDLE_TYPE_VAR_UNK`. Each
installer format gets a copy with the token replaced by an equal-length one
naming that format, which the updater reads to pick its `latest.json` key and
install method. The token must occur exactly once: zero means the binary was
already patched or lost its marker, more than one means two markers disagree.

Usage: patch_bundle_kind.py <binary> <deb|rpm|appimage|nsis|msi> [--out <path>]
Without --out the binary is patched in place.
"""
import argparse
import sys
from pathlib import Path

UNPATCHED = b"__TAURI_BUNDLE_TYPE_VAR_UNK"
TOKENS = {
    "deb": b"__TAURI_BUNDLE_TYPE_VAR_DEB",
    "rpm": b"__TAURI_BUNDLE_TYPE_VAR_RPM",
    "appimage": b"__TAURI_BUNDLE_TYPE_VAR_APP",
    "nsis": b"__TAURI_BUNDLE_TYPE_VAR_NSS",
    "msi": b"__TAURI_BUNDLE_TYPE_VAR_MSI",
}


def patch(data: bytes, kind: str) -> bytes:
    count = data.count(UNPATCHED)
    if count != 1:
        raise SystemExit(
            f"expected the marker {UNPATCHED.decode()} exactly once, found it {count} times"
        )
    token = TOKENS[kind]
    assert len(token) == len(UNPATCHED)
    return data.replace(UNPATCHED, token)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("binary", type=Path)
    parser.add_argument("kind", choices=sorted(TOKENS))
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()

    patched = patch(args.binary.read_bytes(), args.kind)
    out = args.out or args.binary
    out.write_bytes(patched)
    if args.out:
        out.chmod(args.binary.stat().st_mode & 0o777)
    print(f"{out}: bundle marker set to {TOKENS[args.kind].decode()}", file=sys.stderr)


if __name__ == "__main__":
    main()
