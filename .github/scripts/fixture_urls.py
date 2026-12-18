#!/usr/bin/env python3
"""Print the tile URLs the bridge test fetches from the app it updated to.

One URL per line, `<server> <url>`, for a store seeded from the v0.8.0 fixture
(crates/turnout-backend/tests/fixtures/settings-v0.8.0.json):

  orm         a tile of the ORM overlay as NIMBY Rails asks for it (y before x,
              no query, so it follows the fixture's live `orm_options`)
  group       a tile of the fixture's first group, on the port its id maps to
  cartometro  a tile at the center of the fixture's CartoMetro city

The tile is the Bergen tile the backend's endpoint test uses. The group's
layers are local files that don't exist on the runner, so its tile draws
without the network.

Usage: fixture_urls.py --fixture <settings.json> --cities <cities.json>
"""
import argparse
import json
import math
from pathlib import Path

HOST = "http://127.0.0.1"
ORM_PORT = 17854
CARTOMETRO_PORT = 17972
# Groups serve on 17853 + id; an id that lands on the ORM or CartoMetro port
# moves up by 1000 (crates/turnout-backend/src/overlay).
GROUP_BASE_PORT = 17853
GROUP_PORT_SHIFT = 1000
RESERVED_PORTS = (ORM_PORT, CARTOMETRO_PORT)
# (z, x, y): a Bergen tile inside the ORM data (tests/endpoints.rs ORM_TILE).
BERGEN_TILE = (12, 2108, 1180)
CARTOMETRO_BASE = f"{HOST}:{CARTOMETRO_PORT}/"
CARTOMETRO_ZOOM = 13


def group_port(group_id: int) -> int:
    port = GROUP_BASE_PORT + group_id
    return port + GROUP_PORT_SHIFT if port in RESERVED_PORTS else port


def tile_at(lon: float, lat: float, zoom: int) -> tuple[int, int]:
    n = 2**zoom
    x = int((lon + 180.0) / 360.0 * n)
    lat_rad = math.radians(lat)
    y = int((1.0 - math.asinh(math.tan(lat_rad)) / math.pi) / 2.0 * n)
    return x, y


def urls(fixture: dict, cities: dict) -> list[tuple[str, str]]:
    z, x, y = BERGEN_TILE
    group = fixture["overlay_groups"][0]
    template = next(
        layer["xyz_url"]
        for overlay in fixture["overlay_groups"]
        for layer in overlay["layers"]
        if layer.get("xyz_url", "").startswith(CARTOMETRO_BASE)
    )
    city = template.removeprefix(CARTOMETRO_BASE).split("/", 1)[0]
    lon, lat = cities[city]["center"]
    cx, cy = tile_at(lon, lat, CARTOMETRO_ZOOM)
    return [
        ("orm", f"{HOST}:{ORM_PORT}/orm/{z}/{y}/{x}.png"),
        ("group", f"{HOST}:{group_port(group['id'])}/{z}/{x}/{y}"),
        ("cartometro", template.format(z=CARTOMETRO_ZOOM, x=cx, y=cy)),
    ]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--fixture", required=True, type=Path)
    parser.add_argument("--cities", required=True, type=Path)
    args = parser.parse_args()
    fixture = json.loads(args.fixture.read_text())
    cities = json.loads(args.cities.read_text())
    for server, url in urls(fixture, cities):
        print(server, url)


if __name__ == "__main__":
    main()
