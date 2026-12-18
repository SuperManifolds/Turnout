#!/usr/bin/env python3
"""Check that a Turnout settings store kept everything after an update.

Every key in <before> must hold the same value in <after>, apart from the two
launch counters the app rewrites on every start (`run_count`,
`last_seen_version`). Keys only <after> has are listed, not refused: a newer
build may add its own. With --ran VERSION, <after>'s `last_seen_version` must
be VERSION, which shows that build started on this store.

Usage: store_intact.py <before.json> <after.json> [--ran VERSION]
"""
import argparse
import json
import sys
from pathlib import Path

LAUNCH_KEYS = {"run_count", "last_seen_version"}


def differences(before: dict, after: dict) -> list[str]:
    problems = []
    for key, value in before.items():
        if key in LAUNCH_KEYS:
            continue
        if key not in after:
            problems.append(f"{key} is gone")
        elif after[key] != value:
            problems.append(f"{key} changed: {json.dumps(value)} -> {json.dumps(after[key])}")
    return problems


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--ran", help="the version that must have started on the store")
    args = parser.parse_args()
    before = json.loads(args.before.read_text())
    after = json.loads(args.after.read_text())

    problems = differences(before, after)
    if args.ran and after.get("last_seen_version") != args.ran:
        problems.append(
            f"last_seen_version is {after.get('last_seen_version')!r}, so {args.ran} never started on it"
        )
    for key in sorted(set(after) - set(before) - LAUNCH_KEYS):
        print(f"new key {key}: {json.dumps(after[key])}")
    if problems:
        for problem in problems:
            print(f"::error::settings.json: {problem}")
        sys.exit(1)
    groups = len(after.get("overlay_groups", []))
    print(f"settings.json intact: {len(before)} keys, {groups} overlay groups")


if __name__ == "__main__":
    main()
