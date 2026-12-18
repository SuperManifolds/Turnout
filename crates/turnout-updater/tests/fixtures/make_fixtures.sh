#!/usr/bin/env bash
# Regenerates the signed test fixtures in this directory with a fresh,
# throwaway minisign key pair. The secret key lives in a temp dir and is
# deleted on exit, so it is never committed. Needs `minisign` (2.x, with -E
# for Ed25519 keys) and `python3`.
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

VERSION=1.2.3
TIMESTAMP=1796494622

minisign -G -E -W -f -p "$work/test.pub" -s "$work/test.key" >/dev/null
minisign -G -E -W -f -p "$work/other.pub" -s "$work/other.key" >/dev/null
base64 <"$work/test.pub" | tr -d '\n' >test.pub.b64
base64 <"$work/other.pub" | tr -d '\n' >other.pub.b64

python3 - <<'PY'
import gzip, io, tarfile

# 64 KiB of deterministic bytes, so a download spans several chunks.
data = bytearray()
state = 0x2545F491
while len(data) < 64 * 1024:
    state = (state * 1103515245 + 12345) & 0xFFFFFFFF
    data.append(state >> 24)
open("payload.bin", "wb").write(bytes(data))

def pad(prefix, size=64):
    return prefix + bytes(size - len(prefix))

open("Turnout-setup.exe", "wb").write(pad(b"MZ Turnout test NSIS installer"))
open("Turnout.msi", "wb").write(pad(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1 Turnout test MSI"))
open("Turnout.deb", "wb").write(pad(b"!<arch>\ndebian-binary   Turnout test deb"))
open("Turnout.rpm", "wb").write(pad(b"\xed\xab\xee\xdb Turnout test rpm"))

# ELF64 little endian e_machine and thin Mach-O 64 cputype, for both release targets.
for prefix, machine, cpu in [("Turnout", 62, 0x01000007), ("Turnout_arm64", 183, 0x0100000c)]:
    elf = pad(b"\x7fELF\x02\x01\x01", 18) + machine.to_bytes(2, "little")
    open(f"{prefix}.AppImage", "wb").write(pad(elf))

    # A three-file app bundle. The first path component is dropped on install,
    # as tauri-plugin-updater does, so its name does not matter.
    files = {
        "Turnout.app/Contents/Info.plist": b"<plist><dict/></plist>\n",
        "Turnout.app/Contents/MacOS/turnout-tauri": pad(b"\xcf\xfa\xed\xfe" + cpu.to_bytes(4, "little")),
        "Turnout.app/Contents/Resources/version.txt": b"1.2.3\n",
    }
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        dirs = sorted({"/".join(p.split("/")[:i]) for p in files for i in range(1, p.count("/") + 1)})
        for d in dirs:
            info = tarfile.TarInfo(d + "/")
            info.type = tarfile.DIRTYPE
            info.mode = 0o755
            info.mtime = 1796494622
            tar.addfile(info)
        for path, body in files.items():
            info = tarfile.TarInfo(path)
            info.size = len(body)
            info.mode = 0o755 if "/MacOS/" in path else 0o644
            info.mtime = 1796494622
            tar.addfile(info, io.BytesIO(body))
    with open(f"{prefix}.app.tar.gz", "wb") as out:
        out.write(gzip.compress(raw.getvalue(), mtime=0))
PY

sign() {
    local file=$1 comment=$2 out=$3 legacy=${4:-}
    minisign -S ${legacy:+"$legacy"} -s "$work/test.key" -m "$file" -x "$work/sig" -t "$comment" >/dev/null
    base64 <"$work/sig" | tr -d '\n' >"$out"
}

tab=$'\t'
sign payload.bin "timestamp:$TIMESTAMP${tab}file:payload.bin${tab}version:$VERSION" payload.bin.sig.b64
sign payload.bin "timestamp:$TIMESTAMP${tab}file:payload.bin" payload.bin.noversion.sig.b64
sign payload.bin "timestamp:$TIMESTAMP${tab}file:payload.bin${tab}version:$VERSION" payload.bin.legacy.sig.b64 -l
for file in Turnout.app.tar.gz Turnout.AppImage Turnout_arm64.app.tar.gz Turnout_arm64.AppImage Turnout-setup.exe Turnout.msi Turnout.deb Turnout.rpm; do
    sign "$file" "timestamp:$TIMESTAMP${tab}file:$file${tab}version:$VERSION" "$file.sig.b64"
done
