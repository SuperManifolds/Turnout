#!/usr/bin/env python3
"""Check that a Turnout settings store kept everything after an update.

Every key in <before> must hold the same value in <after>, apart from the
values the app rewrites itself: the launch counters it writes on every start
(`run_count`, `last_seen_version`) and the Apple Maps token and tile versions
its refresher keeps current (`apple_*`, as v0.8.0 did). Keys only <after> has
are listed, not refused: a newer build may add its own. With --launched,
<after>'s `run_count` must be higher than <before>'s, which shows the app
started on this store.

Usage: store_intact.py <before.json> <after.json> [--launched]
"""
import argparse
import json
import sys
from pathlib import Path

LAUNCH_KEYS = {"run_count", "last_seen_version"}
APPLE_REFRESHED_KEYS = {"apple_access_key", "apple_map_version", "apple_sat_version"}
APP_MANAGED_KEYS = LAUNCH_KEYS | APPLE_REFRESHED_KEYS


def differences(before: dict, after: dict) -> list[str]:
    problems = []
    for key, value in before.items():
        if key in APP_MANAGED_KEYS:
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
    parser.add_argument("--launched", action="store_true", help="the app must have started on the store")
    args = parser.parse_args()
    before = json.loads(args.before.read_text())
    after = json.loads(args.after.read_text())

    problems = differences(before, after)
    if args.launched and after.get("run_count", 0) <= before.get("run_count", 0):
        problems.append(f"run_count is still {after.get('run_count')!r}, so the app never started on it")
    for key in sorted(set(after) - set(before) - APP_MANAGED_KEYS):
        print(f"new key {key}: {json.dumps(after[key])}")
    if problems:
        for problem in problems:
            print(f"::error::settings.json: {problem}")
        sys.exit(1)
    groups = len(after.get("overlay_groups", []))
    print(f"settings.json intact: {len(before)} keys, {groups} overlay groups")


if __name__ == "__main__":
    main()
