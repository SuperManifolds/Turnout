#!/usr/bin/env python3
"""
Measure Turnout's memory as its whole process set over fixed scenarios, so the
Tauri app (whose webview runs in other processes) and the GPUI app compare fairly.

The metric is per OS: macOS `footprint` (physical footprint, shared pages counted
once, GPU allocations included), Linux PSS from /proc/<pid>/smaps_rollup, Windows
private bytes (Win32_Process.PrivatePageCount). The process set is the app, its
descendants and, on macOS, every process the app is responsible for (WebKit's XPC
services, MTLCompilerService), found with responsibility_get_pid_responsible_for_pid.

Scenarios (each from a fresh launch):
  S1   idle: window open, settle, then sample.
  S2   ORM load: the S2 list of 200 NIMBY Rails ORM tile URLs (no @1x/@2x suffix)
       fetched over HTTP with the window open, sampled during and after.
  S3   tray: the window closed (macOS: the app hidden; Windows: WM_CLOSE to its
       windows; Linux: wmctrl -c), wait, then sample.
  S4   soak: S2 in a loop for 30 minutes; reports growth from minute 5 to 30.
  S2b  preview panning through the gpui-kit driver (GPUI build only).
  S5   normal conditions: the ORM overlay, the base map, 3 map sources with 10
       layers (`seed-settings`), the S2 list in a loop and panning. Reports the max.

Panning (S2b, S5) is either `driver` (gpui-kit driver commands written to the app's
stdin) or `http` (the tiles a pan asks for, fetched over HTTP: the preview's @2x ORM
tiles and each map source's tiles for the S2 list). `http` loads the backend as a
pan does but not the webview's own map.

Usage:
  python3 scripts/measure_memory.py run --app PATH --scenario S1,S2,S3,S4,S5 --out FILE
        [--scratch-home] [--settings FILE] [--pan http|driver|none] [--driver]
        [--settle SECS] [--sample-secs SECS] [--interval SECS] [--note TEXT]...
  python3 scripts/measure_memory.py tiles [--urls]
  python3 scripts/measure_memory.py seed-settings
  python3 scripts/measure_memory.py renderer --bench PATH --out FILE [--workers 1,2,4]

`--scratch-home` runs each scenario with HOME (and on macOS CFFIXED_USER_HOME, which
WebKit's data store follows) set to a new temporary directory, seeded with
`--settings` (S5 always gets `seed-settings` unless `--settings` is given). Windows
resolves its data dirs from known folders, not the environment, so there the app
always uses the real profile.

Standard library only.
"""

import argparse
import concurrent.futures
import ctypes
import json
import math
import os
import platform
import plistlib
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ORM_PORT = 17854
CARTOMETRO_PORT = 17972
GROUP_BASE_PORT = 17853
RELOCATED_PORT_OFFSET = 1000
FIXED_PORTS = range(17853, 19000)
DATA_DIR_NAME = "io.sorlie.turnout"

# The S2 list: a 5 x 2 block of tiles around each centre at each zoom, 200 in all.
S2_CENTRES = [
    ("Berlin", 52.5200, 13.4050),
    ("London", 51.5074, -0.1278),
    ("Oslo", 59.9111, 10.7528),
    ("Zurich", 47.3780, 8.5400),
    ("Tokyo", 35.6812, 139.7671),
]
S2_ZOOMS = (12, 13, 14, 15)
S2_BLOCK = (5, 2)
# A copied ORM link with the default options, as NIMBY Rails requests it.
S2_STYLE = "orm"
S2_QUERY = "tracks=usage"
PREVIEW_SUFFIX = "@2x"
FETCH_CONCURRENCY = 6
FETCH_TIMEOUT_SECS = 120

READY_TIMEOUT_SECS = 180
SETTLE_SECS = 60
SAMPLE_SECS = 60
SAMPLE_INTERVAL_SECS = 10
TRAY_WAIT_SECS = 300
SOAK_MINUTES = 30
SOAK_MARKS_MINUTES = (5, 30)
SOAK_MARK_WINDOW_SECS = 60
S5_MINUTES = 10
STOP_TIMEOUT_SECS = 20
PORT_FREE_TIMEOUT_SECS = 30
RENDERER_HOLD_SECS = 30
RENDERER_INTERVAL_SECS = 3

# The S5 profile: 3 map sources with 10 XYZ layers on public tile servers.
SEED_GROUPS = [
    ("Imagery", [
        ("Esri World Imagery", "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}"),
        ("Esri World Topo", "https://server.arcgisonline.com/ArcGIS/rest/services/World_Topo_Map/MapServer/tile/{z}/{y}/{x}"),
        ("Esri World Street", "https://server.arcgisonline.com/ArcGIS/rest/services/World_Street_Map/MapServer/tile/{z}/{y}/{x}"),
        ("Esri Light Gray", "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}"),
    ]),
    ("Topo", [
        ("OpenTopoMap", "https://a.tile.opentopomap.org/{z}/{x}/{y}.png"),
        ("Esri NatGeo", "https://server.arcgisonline.com/ArcGIS/rest/services/NatGeo_World_Map/MapServer/tile/{z}/{y}/{x}"),
        ("OSM France HOT", "https://a.tile.openstreetmap.fr/hot/{z}/{x}/{y}.png"),
    ]),
    ("CARTO", [
        ("CARTO Voyager", "https://a.basemaps.cartocdn.com/rastertiles/voyager/{z}/{x}/{y}.png"),
        ("CARTO Positron", "https://a.basemaps.cartocdn.com/light_all/{z}/{x}/{y}.png"),
        ("CARTO Dark Matter", "https://a.basemaps.cartocdn.com/dark_all/{z}/{x}/{y}.png"),
    ]),
]

# Driver commands for one pan sweep over a 1200 x 800 window (GPUI build).
DRIVER_PAN = [
    "drag 600 400 to 300 400 duration=400ms",
    "drag 600 400 to 600 150 duration=400ms",
    "drag 300 400 to 900 400 duration=400ms",
    "drag 600 150 to 600 650 duration=400ms",
    "scroll 600 400 0 -240",
    "drag 600 400 to 350 300 duration=400ms",
    "scroll 600 400 0 240",
    "wait 500",
]
DRIVER_SIZE = "1200x800"


# ---------------------------------------------------------------- tiles

def tile_xy(lat, lon, z):
    n = 2 ** z
    x = (lon + 180.0) / 360.0 * n
    lat_rad = math.radians(lat)
    y = (1.0 - math.log(math.tan(lat_rad) + 1.0 / math.cos(lat_rad)) / math.pi) / 2.0 * n
    return int(x), int(y)


def s2_tiles():
    """The S2 list as (z, x, y), in a fixed order."""
    cols, rows = S2_BLOCK
    tiles = []
    for _, lat, lon in S2_CENTRES:
        for z in S2_ZOOMS:
            cx, cy = tile_xy(lat, lon, z)
            for dy in range(rows):
                for dx in range(cols):
                    tiles.append((z, cx - cols // 2 + dx, cy + dy))
    return tiles


def orm_url(z, x, y, suffix=""):
    query = "" if suffix else f"?{S2_QUERY}"
    return f"http://127.0.0.1:{ORM_PORT}/{S2_STYLE}/{z}/{y}/{x}{suffix}.png{query}"


def group_port(group_id):
    port = GROUP_BASE_PORT + group_id
    if port in (ORM_PORT, CARTOMETRO_PORT):
        port += RELOCATED_PORT_OFFSET
    return port


def s2_urls():
    return [orm_url(z, x, y) for z, x, y in s2_tiles()]


def pan_urls(group_ids):
    """What an HTTP pan over the S2 list asks for: preview ORM tiles and each source."""
    tiles = s2_tiles()
    urls = [orm_url(z, x, y, PREVIEW_SUFFIX) for z, x, y in tiles]
    for gid in group_ids:
        port = group_port(gid)
        urls += [f"http://127.0.0.1:{port}/{z}/{x}/{y}" for z, x, y in tiles]
    return urls


def seed_settings():
    groups = []
    for gid, (name, layers) in enumerate(SEED_GROUPS, start=1):
        groups.append({
            "id": gid,
            "name": name,
            "layers": [
                {"name": lname, "visible": True, "opacity": 1.0, "kind": "xyz", "xyz_url": url}
                for lname, url in layers
            ],
        })
    return {"overlay_groups": groups, "tutorial_completed_v2": True}


# ---------------------------------------------------------------- HTTP

def fetch(url):
    try:
        with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_SECS) as resp:
            return resp.status, len(resp.read())
    except urllib.error.HTTPError as err:
        return err.code, 0
    except OSError:
        return None, 0


def fetch_all(urls):
    """Fetches `urls` with FETCH_CONCURRENCY in flight; returns a summary."""
    start = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(FETCH_CONCURRENCY) as pool:
        results = list(pool.map(fetch, urls))
    ok = sum(1 for status, _ in results if status == 200)
    return {
        "urls": len(urls),
        "ok": ok,
        "failed": len(urls) - ok,
        "bytes": sum(size for _, size in results),
        "secs": round(time.monotonic() - start, 2),
    }


def wait_ready(timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        status, _ = fetch(f"http://127.0.0.1:{ORM_PORT}/tilejson.json")
        if status == 200:
            return True
        time.sleep(1)
    return False


# ---------------------------------------------------------------- ports

def listening_ports():
    """Ports in FIXED_PORTS someone listens on, with the owning command."""
    system = platform.system()
    if system == "Windows":
        out = subprocess.run(["netstat", "-ano", "-p", "TCP"], capture_output=True, text=True).stdout
        held = {}
        for line in out.splitlines():
            parts = line.split()
            if len(parts) >= 5 and parts[3] == "LISTENING":
                port = int(parts[1].rsplit(":", 1)[1])
                if port in FIXED_PORTS:
                    held[port] = f"pid {parts[4]}"
        return held
    out = subprocess.run(
        ["lsof", "-nP", f"-iTCP:{FIXED_PORTS.start}-{FIXED_PORTS.stop - 1}", "-sTCP:LISTEN"],
        capture_output=True, text=True,
    ).stdout
    held = {}
    for line in out.splitlines()[1:]:
        parts = line.split()
        port = int(parts[8].rsplit(":", 1)[1])
        held[port] = f"{parts[0]} pid {parts[1]}"
    return held


def wait_ports_free(timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        held = listening_ports()
        if not held:
            return {}
        time.sleep(1)
    return listening_ports()


# ---------------------------------------------------------------- process sets

def ps_table():
    """(pid, ppid, command) for every process (macOS and Linux)."""
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,comm="], capture_output=True, text=True).stdout
    rows = []
    for line in out.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3:
            rows.append((int(parts[0]), int(parts[1]), parts[2]))
    return rows


def descendants(rows, roots):
    found = set(roots)
    changed = True
    while changed:
        changed = False
        for pid, ppid, _ in rows:
            if ppid in found and pid not in found:
                found.add(pid)
                changed = True
    return found


def responsible_pid_fn():
    try:
        libsystem = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        fn = libsystem.responsibility_get_pid_responsible_for_pid
    except (OSError, AttributeError):
        return None
    fn.argtypes = [ctypes.c_int]
    fn.restype = ctypes.c_int
    return fn


def macos_set(root):
    rows = ps_table()
    pids = descendants(rows, {root})
    responsible = responsible_pid_fn()
    if responsible:
        pids |= {pid for pid, _, _ in rows if responsible(pid) in pids}
    names = {pid: Path(cmd).name for pid, _, cmd in rows}
    return {pid: names.get(pid, "?") for pid in pids}


def sample_macos(root, workdir):
    procs = macos_set(root)
    out = Path(workdir) / "footprint.json"
    args = ["footprint", "-j", str(out)]
    for pid in sorted(procs):
        args += ["-p", str(pid)]
    subprocess.run(args, capture_output=True, text=True)
    data = json.loads(out.read_text())
    if not data.get("processes"):
        raise ValueError(f"footprint found none of {sorted(procs)}")
    by_name, gpu = {}, 0
    for proc in data.get("processes", []):
        by_name[proc["name"]] = by_name.get(proc["name"], 0) + proc["footprint"]
        gpu += sum(
            cat["dirty"] for name, cat in proc["categories"].items()
            if "graphics" in name or name.startswith("IOAccelerator") or name == "IOSurface"
        )
    return {"total": data["total footprint"], "gpu": gpu, "rss": rss_of(procs), "by_process": by_name, "pids": len(procs)}


def rss_of(pids):
    out = subprocess.run(["ps", "-o", "rss=", "-p", ",".join(str(p) for p in pids)],
                         capture_output=True, text=True).stdout
    return sum(int(v) * 1024 for v in out.split())


def linux_children(pid):
    kids = []
    for task in Path(f"/proc/{pid}/task").glob("*"):
        try:
            kids += [int(c) for c in (task / "children").read_text().split()]
        except OSError:
            pass
    return kids


def sample_linux(root, _workdir):
    pids, todo = set(), [root]
    while todo:
        pid = todo.pop()
        if pid not in pids:
            pids.add(pid)
            todo += linux_children(pid)
    total, by_name = 0, {}
    for pid in pids:
        try:
            rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
            name = Path(f"/proc/{pid}/comm").read_text().strip()
        except OSError:
            continue
        pss = next((int(l.split()[1]) * 1024 for l in rollup.splitlines() if l.startswith("Pss:")), 0)
        total += pss
        by_name[name] = by_name.get(name, 0) + pss
    return {"total": total, "gpu": None, "by_process": by_name, "pids": len(pids)}


def sample_windows(root, _workdir):
    cmd = (
        "Get-CimInstance Win32_Process | "
        "Select-Object ProcessId,ParentProcessId,Name,PrivatePageCount | ConvertTo-Json -Compress"
    )
    out = subprocess.run(["powershell", "-NoProfile", "-Command", cmd], capture_output=True, text=True).stdout
    rows = json.loads(out)
    table = [(r["ProcessId"], r["ParentProcessId"], r["Name"]) for r in rows]
    pids = descendants(table, {root})
    total, by_name = 0, {}
    for r in rows:
        if r["ProcessId"] in pids:
            size = int(r["PrivatePageCount"] or 0)
            total += size
            by_name[r["Name"]] = by_name.get(r["Name"], 0) + size
    return {"total": total, "gpu": None, "by_process": by_name, "pids": len(pids)}


METRICS = {
    "Darwin": ("footprint", sample_macos),
    "Linux": ("pss", sample_linux),
    "Windows": ("private_bytes", sample_windows),
}


class Sampler:
    """Samples the process set every `interval` seconds on a thread."""

    def __init__(self, root, interval, workdir):
        self.root = root
        self.interval = interval
        self.workdir = workdir
        self.samples = []
        self.start = time.monotonic()
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def sample_once(self):
        _, fn = METRICS[platform.system()]
        sample = fn(self.root, self.workdir)
        sample["t"] = round(time.monotonic() - self.start, 1)
        self.samples.append(sample)

    def _run(self):
        while not self._stop.is_set():
            began = time.monotonic()
            try:
                self.sample_once()
            except (OSError, ValueError, KeyError) as err:
                print(f"sample failed: {err}", file=sys.stderr)
            self._stop.wait(max(0.0, self.interval - (time.monotonic() - began)))

    def __enter__(self):
        self.start = time.monotonic()
        self._thread.start()
        return self

    def __exit__(self, *_):
        self._stop.set()
        self._thread.join()


def stats(samples, key="total"):
    values = [s[key] for s in samples if s.get(key) is not None]
    if not values:
        return None
    return {
        "n": len(values),
        "p50": int(statistics.median(values)),
        "max": max(values),
        "min": min(values),
        "mean": int(statistics.fmean(values)),
    }


def max_sample(samples):
    return max(samples, key=lambda s: s["total"]) if samples else None


# ---------------------------------------------------------------- the app

def bundle_executable(app):
    info = plistlib.loads((Path(app) / "Contents" / "Info.plist").read_bytes())
    return Path(app) / "Contents" / "MacOS" / info["CFBundleExecutable"], info.get("CFBundleShortVersionString")


def data_dir(home):
    system = platform.system()
    if system == "Darwin":
        return Path(home) / "Library" / "Application Support" / DATA_DIR_NAME
    return Path(home) / ".local" / "share" / DATA_DIR_NAME


class App:
    """One launch of the app under test."""

    def __init__(self, app, home, driver):
        self.app = Path(app)
        self.home = home
        self.driver = driver
        self.root = None
        self.proc = None
        self.stdin = None

    def env(self):
        env = {}
        if self.home:
            env["HOME"] = str(self.home)
            if platform.system() == "Darwin":
                env["CFFIXED_USER_HOME"] = str(self.home)
        if self.driver:
            env["GPUI_KIT_DRIVER"] = "stdin"
            env["GPUI_KIT_DRIVER_SIZE"] = DRIVER_SIZE
        return env

    def launch(self):
        if platform.system() == "Darwin" and self.app.suffix == ".app":
            self._launch_bundle()
        else:
            self._launch_exec()

    def _launch_bundle(self):
        """`open -n -g`: LaunchServices makes the app responsible for its XPC services
        and doesn't bring it to the front."""
        exe, _ = bundle_executable(self.app)
        before = {pid for pid, _, _ in ps_table()}
        args = ["open", "-n", "-g"]
        for key, value in self.env().items():
            args += ["--env", f"{key}={value}"]
        if self.driver:
            fifo = Path(tempfile.mkdtemp(prefix="turnout-driver-")) / "stdin"
            os.mkfifo(fifo)
            args += ["--stdin", str(fifo)]
        subprocess.run(args + ["-a", str(self.app)], check=True)
        if self.driver:
            self.stdin = open(fifo, "w")
        exe_real = str(exe.resolve())
        deadline = time.monotonic() + READY_TIMEOUT_SECS
        while time.monotonic() < deadline and self.root is None:
            rows = ps_table()
            ours = {pid for pid, _, cmd in rows if pid not in before and str(Path(cmd).resolve()) == exe_real}
            parents = {pid for pid, ppid, _ in rows if pid in ours and ppid not in ours}
            self.root = min(parents) if parents else None
            time.sleep(0.5)
        if self.root is None:
            raise RuntimeError(f"{self.app} did not start")

    def _launch_exec(self):
        env = dict(os.environ, **self.env())
        if platform.system() == "Linux" and self.home:
            for key in ("XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"):
                env.pop(key, None)
        stdin = subprocess.PIPE if self.driver else subprocess.DEVNULL
        self.proc = subprocess.Popen([str(self.app)], env=env, stdin=stdin,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True)
        self.root = self.proc.pid
        self.stdin = self.proc.stdin

    def send(self, lines):
        for line in lines:
            self.stdin.write(line + "\n")
        self.stdin.flush()

    def stop(self):
        if self.root is None:
            return
        if self.proc:
            self.proc.terminate()
            try:
                self.proc.wait(STOP_TIMEOUT_SECS)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        else:
            stop_pid(self.root)
        if self.stdin:
            try:
                self.stdin.close()
            except OSError:
                pass


def stop_pid(pid):
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + STOP_TIMEOUT_SECS
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.5)
    os.kill(pid, signal.SIGKILL)


def hide_macos(pid):
    """Hides the app (as Cmd-H does) through NSRunningApplication."""
    objc = ctypes.cdll.LoadLibrary("/usr/lib/libobjc.A.dylib")
    ctypes.cdll.LoadLibrary("/System/Library/Frameworks/AppKit.framework/AppKit")
    objc.objc_getClass.restype = ctypes.c_void_p
    objc.objc_getClass.argtypes = [ctypes.c_char_p]
    objc.sel_registerName.restype = ctypes.c_void_p
    objc.sel_registerName.argtypes = [ctypes.c_char_p]
    by_pid = ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int)(("objc_msgSend", objc))
    call = ctypes.CFUNCTYPE(ctypes.c_byte, ctypes.c_void_p, ctypes.c_void_p)(("objc_msgSend", objc))
    cls = objc.objc_getClass(b"NSRunningApplication")
    app = by_pid(cls, objc.sel_registerName(b"runningApplicationWithProcessIdentifier:"), pid)
    if not app:
        raise RuntimeError(f"no running application for pid {pid}")
    call(app, objc.sel_registerName(b"hide"))
    return "app hidden (NSRunningApplication hide)"


def close_windows_windows(pid):
    """Posts WM_CLOSE to the pid's visible top-level windows, as the close button does."""
    user32 = ctypes.windll.user32
    wm_close = 0x0010
    closed = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def each(hwnd, _):
        owner = ctypes.c_ulong()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            user32.PostMessageW(hwnd, wm_close, 0, 0)
            closed.append(hwnd)
        return True

    user32.EnumWindows(each, 0)
    return f"WM_CLOSE posted to {len(closed)} window(s)"


def close_windows_linux(pid):
    out = subprocess.run(["wmctrl", "-lp"], capture_output=True, text=True, check=True).stdout
    ids = [line.split()[0] for line in out.splitlines() if line.split()[2] == str(pid)]
    for wid in ids:
        subprocess.run(["wmctrl", "-i", "-c", wid], check=True)
    return f"wmctrl closed {len(ids)} window(s)"


def to_tray(pid):
    system = platform.system()
    if system == "Darwin":
        return hide_macos(pid)
    if system == "Windows":
        return close_windows_windows(pid)
    return close_windows_linux(pid)


# ---------------------------------------------------------------- scenarios

def fresh_home(settings):
    home = Path(tempfile.mkdtemp(prefix="turnout-measure-"))
    if settings is not None:
        target = data_dir(home)
        target.mkdir(parents=True)
        (target / "settings.json").write_text(json.dumps(settings, indent=2))
    return home


def pan_stimulus(app, opts, group_ids):
    if opts.pan == "driver":
        app.send(DRIVER_PAN)
        return {"driver_commands": len(DRIVER_PAN)}
    if opts.pan == "http":
        return fetch_all(pan_urls(group_ids))
    return None


def scenario_s1(app, opts, workdir, _groups):
    with Sampler(app.root, opts.interval, workdir) as sampler:
        time.sleep(opts.sample_secs)
    return {"samples": sampler.samples}


def scenario_s2(app, opts, workdir, _groups):
    with Sampler(app.root, opts.interval, workdir) as sampler:
        load = fetch_all(s2_urls())
        time.sleep(opts.sample_secs)
    return {"fetch": load, "samples": sampler.samples}


def scenario_s3(app, opts, workdir, _groups):
    how = to_tray(app.root)
    time.sleep(opts.tray_wait)
    with Sampler(app.root, opts.interval, workdir) as sampler:
        time.sleep(opts.sample_secs)
    return {"tray": how, "tray_wait_secs": opts.tray_wait, "samples": sampler.samples}


def loop_until(deadline, body):
    passes = []
    while time.monotonic() < deadline:
        passes.append(body())
    return passes


def scenario_s4(app, opts, workdir, _groups):
    with Sampler(app.root, opts.interval, workdir) as sampler:
        deadline = sampler.start + opts.soak_minutes * 60
        passes = loop_until(deadline, lambda: fetch_all(s2_urls()))
    marks = {}
    for minute in SOAK_MARKS_MINUTES:
        centre = min(minute, opts.soak_minutes) * 60
        window = [s for s in sampler.samples if abs(s["t"] - centre) <= SOAK_MARK_WINDOW_SECS / 2]
        if not window and minute == SOAK_MARKS_MINUTES[-1]:
            window = sampler.samples[-max(1, SOAK_MARK_WINDOW_SECS // opts.interval):]
        marks[f"minute_{minute}"] = int(statistics.median(s["total"] for s in window)) if window else None
    first, last = (marks[f"minute_{m}"] for m in SOAK_MARKS_MINUTES)
    growth = round((last - first) / first * 100, 2) if first and last else None
    return {
        "passes": len(passes),
        "failed_fetches": sum(p["failed"] for p in passes),
        "marks": marks,
        "growth_pct": growth,
        "samples": sampler.samples,
    }


def scenario_s2b(app, opts, workdir, groups):
    if opts.pan != "driver":
        raise RuntimeError("S2b pans the GPUI preview and needs --pan driver")
    with Sampler(app.root, opts.interval, workdir) as sampler:
        deadline = sampler.start + opts.sample_secs
        sweeps = loop_until(deadline, lambda: pan_stimulus(app, opts, groups))
    return {"pan_sweeps": len(sweeps), "samples": sampler.samples}


def scenario_s5(app, opts, workdir, groups):
    def one_pass():
        orm = fetch_all(s2_urls())
        pan = pan_stimulus(app, opts, groups)
        return {"orm": orm, "pan": pan}

    with Sampler(app.root, opts.interval, workdir) as sampler:
        deadline = sampler.start + opts.s5_minutes * 60
        passes = loop_until(deadline, one_pass)
    return {
        "passes": len(passes),
        "first_pass": passes[0] if passes else None,
        "failed_orm_fetches": sum(p["orm"]["failed"] for p in passes),
        "pan_method": opts.pan,
        "samples": sampler.samples,
    }


SCENARIOS = {
    "S1": scenario_s1,
    "S2": scenario_s2,
    "S3": scenario_s3,
    "S4": scenario_s4,
    "S2b": scenario_s2b,
    "S5": scenario_s5,
}


def scenario_settings(name, opts):
    if opts.settings:
        return json.loads(Path(opts.settings).read_text())
    return seed_settings() if name == "S5" else None


def run_scenario(name, opts):
    held = wait_ports_free(PORT_FREE_TIMEOUT_SECS)
    if held:
        raise RuntimeError(f"ports held before {name}: {held}")
    settings = scenario_settings(name, opts)
    home = fresh_home(settings) if opts.scratch_home else None
    groups = [g["id"] for g in (settings or {}).get("overlay_groups", [])]
    workdir = tempfile.mkdtemp(prefix="turnout-measure-work-")
    app = App(opts.app, home, opts.driver)
    started = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    app.launch()
    try:
        if not wait_ready(READY_TIMEOUT_SECS):
            raise RuntimeError(f"ORM server not up within {READY_TIMEOUT_SECS}s")
        time.sleep(opts.settle)
        result = SCENARIOS[name](app, opts, workdir, groups)
    finally:
        app.stop()
        shutil.rmtree(workdir, ignore_errors=True)
    result.update({
        "started": started,
        "settle_secs": opts.settle,
        "home": str(home) if home else "real profile",
        "settings": "seed-settings" if settings and not opts.settings else opts.settings,
        "stats": stats(result["samples"]),
        "gpu_stats": stats(result["samples"], "gpu"),
        "max_sample": max_sample(result["samples"]),
    })
    if home:
        shutil.rmtree(home, ignore_errors=True)
    return result


def app_version(app):
    if Path(app).suffix == ".app":
        return bundle_executable(app)[1]
    return None


def cmd_run(opts):
    metric, _ = METRICS[platform.system()]
    names = [n.strip() for n in opts.scenario.split(",") if n.strip()]
    unknown = [n for n in names if n not in SCENARIOS]
    if unknown:
        sys.exit(f"unknown scenario(s): {', '.join(unknown)}")
    report = {
        "tool": "scripts/measure_memory.py",
        "os": f"{platform.system()} {platform.release()}",
        "machine": platform.machine(),
        "app": {"path": str(opts.app), "version": app_version(opts.app)},
        "metric": metric,
        "unit": "bytes",
        "interval_secs": opts.interval,
        "s2_list": {"tiles": len(s2_tiles()), "first_url": s2_urls()[0], "concurrency": FETCH_CONCURRENCY},
        "notes": opts.note or [],
        "scenarios": {},
    }
    out = Path(opts.out)
    for name in names:
        print(f"{name}: running", file=sys.stderr)
        try:
            report["scenarios"][name] = run_scenario(name, opts)
        except (RuntimeError, OSError, subprocess.CalledProcessError) as err:
            report["scenarios"][name] = {"error": str(err)}
        out.write_text(json.dumps(report, indent=1))
        summary = report["scenarios"][name].get("stats") or report["scenarios"][name]
        print(f"{name}: {summary}", file=sys.stderr)


# ---------------------------------------------------------------- renderer

def read_phase(proc):
    line = proc.stdout.readline()
    if not line:
        raise RuntimeError("orm-bench exited early")
    return json.loads(line), time.monotonic()


def app_mln_threads():
    """MLN_BACKGROUND_THREADS as the app sets it: half the cores, clamped to 4..8."""
    return min(max((os.cpu_count() or 8) // 2, 4), 8)


def phase_stats(samples, start, end):
    window = [s for s in samples if start <= s["t"] < end]
    return {
        "total": stats(window),
        "gpu": stats(window, "gpu"),
        "rss": stats(window, "rss"),
    }


def renderer_run(opts, tiles_file, workers):
    """One `orm-bench workers` run, sampled throughout, split by phase."""
    env = dict(os.environ, MLN_BACKGROUND_THREADS=str(opts.mln_threads))
    proc = subprocess.Popen([opts.bench, "workers", str(tiles_file), str(workers), str(opts.hold)],
                            stdout=subprocess.PIPE, text=True, env=env)
    workdir = tempfile.mkdtemp(prefix="turnout-measure-work-")
    try:
        with Sampler(proc.pid, opts.interval, workdir) as sampler:
            idle, idle_at = read_phase(proc)
            rendered, rendered_at = read_phase(proc)
            proc.wait()
    finally:
        if proc.poll() is None:
            proc.kill()
        shutil.rmtree(workdir, ignore_errors=True)
    idle_t = idle_at - sampler.start
    render_start = idle_t + opts.hold
    rendered_t = rendered_at - sampler.start
    phases = {
        "idle": phase_stats(sampler.samples, idle_t, render_start),
        "rendering": phase_stats(sampler.samples, render_start, rendered_t),
        "rendered": phase_stats(sampler.samples, rendered_t, rendered_t + opts.hold),
    }
    idle_p50 = phases["idle"]["total"]["p50"]
    return {
        "workers": workers,
        "idle": idle,
        "rendered": rendered,
        "exit_code": proc.returncode,
        "phases": phases,
        "peak_cost": phases["rendering"]["total"]["max"] - idle_p50 if phases["rendering"]["total"] else None,
        "held_cost": phases["rendered"]["total"]["p50"] - idle_p50,
        "samples": sampler.samples,
    }


def cmd_renderer(opts):
    """Runs `orm-bench workers` per worker count and samples it through each phase."""
    tiles_file = Path(tempfile.mkdtemp(prefix="turnout-tiles-")) / "s2.txt"
    tiles_file.write_text("".join(f"{z} {x} {y}\n" for z, x, y in s2_tiles()))
    metric, _ = METRICS[platform.system()]
    runs = []
    for workers in [int(n) for n in opts.workers.split(",")]:
        runs.append(renderer_run(opts, tiles_file, workers))
        print(json.dumps(runs[-1]["rendered"]), file=sys.stderr)
    Path(opts.out).write_text(json.dumps({
        "tool": "scripts/measure_memory.py renderer",
        "bench": str(opts.bench),
        "os": f"{platform.system()} {platform.release()}",
        "machine": platform.machine(),
        "metric": metric,
        "unit": "bytes",
        "tiles": len(s2_tiles()),
        "hold_secs": opts.hold,
        "interval_secs": opts.interval,
        "mln_background_threads": opts.mln_threads,
        "notes": opts.note or [],
        "runs": runs,
    }, indent=1))


# ---------------------------------------------------------------- CLI

def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    run = sub.add_parser("run", help="measure the app over scenarios")
    run.add_argument("--app", required=True, help="the .app bundle (macOS) or the executable")
    run.add_argument("--scenario", default="S1,S2,S3,S4,S5")
    run.add_argument("--out", required=True)
    run.add_argument("--scratch-home", action="store_true")
    run.add_argument("--settings", help="settings.json to seed every scenario with")
    run.add_argument("--pan", choices=["http", "driver", "none"], default="http")
    run.add_argument("--driver", action="store_true", help="start the gpui-kit driver on stdin")
    run.add_argument("--settle", type=int, default=SETTLE_SECS)
    run.add_argument("--sample-secs", type=int, default=SAMPLE_SECS)
    run.add_argument("--interval", type=int, default=SAMPLE_INTERVAL_SECS)
    run.add_argument("--tray-wait", type=int, default=TRAY_WAIT_SECS)
    run.add_argument("--soak-minutes", type=int, default=SOAK_MINUTES)
    run.add_argument("--s5-minutes", type=int, default=S5_MINUTES)
    run.add_argument("--note", action="append")

    tiles = sub.add_parser("tiles", help="print the S2 list as `z x y` lines")
    tiles.add_argument("--urls", action="store_true", help="print the URLs instead")

    sub.add_parser("seed-settings", help="print the S5 settings.json")

    renderer = sub.add_parser("renderer", help="measure orm-bench workers")
    renderer.add_argument("--bench", required=True, help="path to the orm-bench binary")
    renderer.add_argument("--out", required=True)
    renderer.add_argument("--workers", default="1,2,4")
    renderer.add_argument("--hold", type=int, default=RENDERER_HOLD_SECS)
    renderer.add_argument("--interval", type=int, default=RENDERER_INTERVAL_SECS)
    renderer.add_argument("--mln-threads", type=int, default=app_mln_threads(),
                          help="MLN_BACKGROUND_THREADS for the bench (default: as the app sets it)")
    renderer.add_argument("--note", action="append")

    opts = parser.parse_args()
    if opts.command == "run":
        cmd_run(opts)
    elif opts.command == "tiles":
        lines = s2_urls() if opts.urls else [f"{z} {x} {y}" for z, x, y in s2_tiles()]
        print("\n".join(lines))
    elif opts.command == "seed-settings":
        print(json.dumps(seed_settings(), indent=2))
    else:
        cmd_renderer(opts)


if __name__ == "__main__":
    main()
