#!/usr/bin/env python3
"""Check that every release artifact's app binary carries its bundle marker.

The Tauri updater (and Turnout's own) reads the bundle type from a 27-byte token
the bundler patches into the binary, then picks the `latest.json` key and
install method from it. This extracts the app binary from each artifact and
asserts it holds exactly one marker, the one its format should have:

  .deb DEB, .rpm RPM, .AppImage APP, *_setup.exe NSS, .msi MSI,
  .app.tar.gz and .dmg UNK (the bundler never patches macOS bundles).

Usage:
  marker_grep.py --dir dist                 # artifacts already on disk
  marker_grep.py --release v0.8.0 v0.7.4    # download, check, delete
  marker_grep.py --all-releases             # every published release
Needs 7z (exe, msi), bsdtar (rpm), unsquashfs or 7z (AppImage) and, for .dmg on
macOS, hdiutil. Downloads go through `gh release download`.
"""
import argparse
import io
import json
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

DEFAULT_REPO = "SuperManifolds/Turnout"
MARKER = re.compile(rb"__TAURI_BUNDLE_TYPE_VAR_([A-Z]{3})")
BINARY_NAMES = {"turnout-tauri", "turnout-tauri.exe"}
SQUASHFS_MAGIC = b"hsqs"


def expected_marker(name: str) -> str | None:
    if name.endswith(".sig") or name == "latest.json":
        return None
    for suffix, marker in (
        (".deb", "DEB"),
        (".rpm", "RPM"),
        (".AppImage", "APP"),
        ("_setup.exe", "NSS"),
        ("-setup.exe", "NSS"),
        (".msi", "MSI"),
        (".app.tar.gz", "UNK"),
        (".dmg", "UNK"),
    ):
        if name.endswith(suffix):
            return marker
    return None


def run(*cmd: str, cwd: Path | None = None) -> bytes:
    result = subprocess.run(cmd, cwd=cwd, capture_output=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"{cmd[0]} failed: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def binaries_under(root: Path) -> list[Path]:
    """Regular files that hold a marker. Installers name the app binary in
    different ways (an MSI cab stores it under its file id), so scan them all."""
    found = []
    for path in root.rglob("*"):
        if path.is_file() and not path.is_symlink() and MARKER.search(path.read_bytes()):
            found.append(path)
    return found


def deb_binary(artifact: Path, _work: Path) -> list[bytes]:
    data = artifact.read_bytes()
    if not data.startswith(b"!<arch>\n"):
        raise RuntimeError("not an ar archive")
    offset = 8
    while offset < len(data):
        header = data[offset : offset + 60]
        name = header[:16].decode().strip().rstrip("/")
        size = int(header[48:58].decode().strip())
        body = data[offset + 60 : offset + 60 + size]
        offset += 60 + size + (size & 1)
        if not name.startswith("data.tar"):
            continue
        if name.endswith(".zst"):
            body = subprocess.run(["zstd", "-dc"], input=body, capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(body)) as tar:
            for member in tar.getmembers():
                if member.isfile() and member.name.removeprefix("./") == "usr/bin/turnout-tauri":
                    return [tar.extractfile(member).read()]
        raise RuntimeError("no usr/bin/turnout-tauri in data.tar")
    raise RuntimeError("no data.tar member")


def rpm_binary(artifact: Path, _work: Path) -> list[bytes]:
    return [run("bsdtar", "-xOf", str(artifact), "./usr/bin/turnout-tauri")]


def read_app_executable(artifact: Path, size: int = -1) -> bytes:
    with tarfile.open(artifact, mode="r|gz") as tar:
        for member in tar:
            if member.isfile() and member.name.endswith("/Contents/MacOS/turnout-tauri"):
                return tar.extractfile(member).read(size)
    raise RuntimeError("no Contents/MacOS/turnout-tauri")


def app_tar_binary(artifact: Path, _work: Path) -> list[bytes]:
    return [read_app_executable(artifact)]


def appimage_binary(artifact: Path, work: Path) -> list[bytes]:
    data = artifact.read_bytes()
    offset = data.find(SQUASHFS_MAGIC)
    while offset >= 0 and data[offset + 28 : offset + 30] != b"\x04\x00":
        offset = data.find(SQUASHFS_MAGIC, offset + 4)
    if offset < 0:
        raise RuntimeError("no squashfs image")
    image = work / "fs.squashfs"
    image.write_bytes(data[offset:])
    del data
    out = work / "root"
    if shutil.which("unsquashfs"):
        run("unsquashfs", "-d", str(out), str(image), "usr/bin/turnout-tauri")
    else:
        run("7z", "x", "-y", f"-o{out}", str(image), "usr/bin/turnout-tauri")
    return [(out / "usr/bin/turnout-tauri").read_bytes()]


def sevenzip_binaries(artifact: Path, work: Path) -> list[bytes]:
    out = work / "x"
    run("7z", "x", "-y", f"-o{out}", str(artifact))
    for cab in list(out.rglob("*.cab")):
        run("7z", "x", "-y", f"-o{cab.parent / (cab.name + '.d')}", str(cab))
    return [path.read_bytes() for path in binaries_under(out)]


def dmg_binary(artifact: Path, work: Path) -> list[bytes]:
    mount = work / "mnt"
    mount.mkdir()
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", str(mount), str(artifact))
    try:
        return [path.read_bytes() for path in mount.glob("*.app/Contents/MacOS/turnout-tauri")]
    finally:
        run("hdiutil", "detach", str(mount))


EXTRACTORS = {
    "DEB": deb_binary,
    "RPM": rpm_binary,
    "APP": appimage_binary,
    "NSS": sevenzip_binaries,
    "MSI": sevenzip_binaries,
}


def extractor_for(name: str):
    if name.endswith(".dmg"):
        return dmg_binary
    if name.endswith(".app.tar.gz"):
        return app_tar_binary
    return EXTRACTORS[expected_marker(name)]


def check_artifact(artifact: Path) -> str | None:
    """None when the artifact's binary carries exactly its marker, else why not."""
    expected = expected_marker(artifact.name)
    with tempfile.TemporaryDirectory() as work:
        try:
            binaries = extractor_for(artifact.name)(artifact, Path(work))
        except (RuntimeError, KeyError, OSError, subprocess.CalledProcessError) as err:
            return f"could not extract the app binary: {err}"
    markers = [m.decode() for binary in binaries for m in MARKER.findall(binary)]
    if markers != [expected]:
        return f"expected marker [{expected}], found {markers or 'none'} in {len(binaries)} binary file(s)"
    return None


def check_dir(directory: Path, label: str) -> list[str]:
    failures = []
    for artifact in sorted(directory.iterdir()):
        expected = expected_marker(artifact.name)
        if expected is None:
            continue
        if artifact.name.endswith(".dmg") and not shutil.which("hdiutil"):
            print(f"{label}/{artifact.name}: skipped, .dmg needs hdiutil (macOS)")
            continue
        problem = check_artifact(artifact)
        status = "ok" if problem is None else f"FAIL: {problem}"
        print(f"{label}/{artifact.name}: {expected} {status}", flush=True)
        if problem is not None:
            failures.append(f"{label}/{artifact.name}: {problem}")
    return failures


def published_tags(repo: str) -> list[str]:
    out = run("gh", "release", "list", "-R", repo, "--limit", "1000", "--exclude-drafts", "--json", "tagName")
    return [release["tagName"] for release in json.loads(out)]


def check_release(repo: str, tag: str) -> list[str]:
    with tempfile.TemporaryDirectory(prefix=f"marker-{tag}-") as download:
        run("gh", "release", "download", tag, "-R", repo, "-D", download, "--skip-existing")
        return check_dir(Path(download), tag)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--dir", type=Path)
    source.add_argument("--release", nargs="+", metavar="TAG")
    source.add_argument("--all-releases", action="store_true")
    parser.add_argument("--repo", default=DEFAULT_REPO)
    args = parser.parse_args()

    if args.dir:
        failures = check_dir(args.dir, args.dir.name)
    else:
        tags = args.release or published_tags(args.repo)
        failures = [failure for tag in tags for failure in check_release(args.repo, tag)]
    if failures:
        print(f"\n{len(failures)} artifact(s) without their bundle marker:", file=sys.stderr)
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        sys.exit(1)
    print("every artifact carries its bundle marker")


if __name__ == "__main__":
    main()
