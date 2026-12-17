#!/usr/bin/env python3
"""
Refresh Turnout's bundled CartoMetro grids (crates/turnout-backend/resources/cartometro/cities.json)
from the live map pages.

CartoMetro re-renders a city's map at a new size without always bumping its version,
and Turnout fetches the tiles live, so a stale grid draws the map at the wrong scale
and offset. Each page at https://cartometro.com/cartes/<slug> sets its map up with

    cm_add_ol_map(center_lon, center_lat, lon_min, lon_max, lat_min, lat_max,
                  title, version, prefix, prefix, nb_levels, mini_map_only,
                  zoom_level, level_0_width, level_max_width, level_max_height)

The full image is `level_max_width` x `level_max_height` pixels over the WGS84
extent, linear in Web Mercator. The per-level sizes come from the page's older
`cm_add_map(..., Array(Array(w, h), ...), ...)` call, which most pages still carry in
a comment; without it, level z is the full image halved `nb_levels - 1 - z` times and
rounded down (the two differ by at most a pixel on a few low levels).

Usage: python3 scripts/update_cartometro_cities.py [slug...]
(with no argument every city already in cities.json is refreshed)
"""

import json
import re
import sys
import urllib.request
from pathlib import Path

CITIES = Path(__file__).resolve().parent.parent / "crates/turnout-backend/resources/cartometro/cities.json"
PAGE_URL = "https://cartometro.com/cartes/{slug}"
TILE_SIZE = 300
USER_AGENT = "Mozilla/5.0 (Turnout cities.json refresh)"
OL_CALL = re.compile(r"cm_add_ol_map\s*\(([^;]*?)\)\s*;")
LEGACY_CALL = re.compile(r"cm_add_map\s*\(([^;]*)")
SIZE = re.compile(r"Array\s*\(\s*(\d+)\s*,\s*(\d+)\s*\)")
ARG = re.compile(r"\s*(`[^`]*`|\"[^\"]*\"|'[^']*'|[^,]+)")


def fetch_page(slug):
    req = urllib.request.Request(PAGE_URL.format(slug=slug), headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read().decode("utf-8", errors="replace")


def parse_args(call):
    return [a.strip().strip("`\"'") for a in ARG.findall(call) if a.strip()]


def level_sizes(html, levels, max_w, max_h):
    legacy = LEGACY_CALL.search(html)
    if legacy:
        sizes = [[int(w), int(h)] for w, h in SIZE.findall(legacy.group(1))]
        if len(sizes) == levels and sizes[-1] == [max_w, max_h]:
            return sizes
    return [[max_w >> (levels - 1 - z), max_h >> (levels - 1 - z)] for z in range(levels)]


def city_from_page(slug, html):
    match = OL_CALL.search(html)
    if not match:
        raise ValueError(f"{slug}: no cm_add_ol_map call on the page")
    args = parse_args(match.group(1))
    if len(args) != 16:
        raise ValueError(f"{slug}: cm_add_ol_map has {len(args)} arguments, expected 16")
    center_lon, center_lat, lon_min, lon_max, lat_min, lat_max = map(float, args[:6])
    version, prefix = args[7], args[8]
    levels = int(args[10])
    max_w, max_h = int(args[14]), int(args[15])
    sizes = level_sizes(html, levels, max_w, max_h)
    return {
        "prefix": prefix,
        "version": version,
        "extent": [lon_min, lat_min, lon_max, lat_max],
        "center": [center_lon, center_lat],
        "zoom_sizes": sizes,
        "tile_size": TILE_SIZE,
    }


def main():
    cities = json.loads(CITIES.read_text())
    slugs = sys.argv[1:] or sorted(cities)
    failed = []
    for slug in slugs:
        try:
            fresh = city_from_page(slug, fetch_page(slug))
        except (OSError, ValueError) as err:
            failed.append(slug)
            print(f"FAILED {slug}: {err}", file=sys.stderr)
            continue
        status = "unchanged" if cities.get(slug) == fresh else "updated"
        cities[slug] = fresh
        print(f"{status} {slug}")
    CITIES.write_text(json.dumps(cities, indent=1))
    if failed:
        sys.exit(f"{len(failed)} cities failed: {' '.join(failed)}")


if __name__ == "__main__":
    main()
