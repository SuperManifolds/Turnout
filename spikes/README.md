# GPUI spikes (P0b)

Throwaway crates for plan phase P0b, outside the Turnout workspace. Each crate
is its own workspace with its own `Cargo.lock`. They share `spikes/target`
(`.cargo/config.toml`) and build with Rust 1.100.1 (`rust-toolchain.toml`).
Results go to `thoughts/plans/gpui-rewrite/spikes.md` in the main checkout.

Every spike logs to stdout and to `<SPIKE_LOG_DIR or cwd>/<name>-<os>-<time>.log`,
because a Windows GUI process started as a scheduled task has no console.
Memory figures are macOS physical footprint, Windows private bytes and Linux PSS.

Build any of them from its directory with `cargo build --release`; the binary
lands in `spikes/target/release/`.

| Crate | What it checks |
|---|---|
| `tray` | tray-icon 0.25 (`ksni` on Linux) inside `gpui_kit::application().run`, events over a channel into `cx.spawn` |
| `soak` | 400 distinct 512 px `RenderImage`s painted with `paint_image` for 30 minutes, memory logged (gpui#110 on D3D11) |
| `mbgl` | a GPUI window drawing while 2 worker threads render 100 ORM tiles with `maplibre_native` (A6) |
| `openfail` | `open_window` forced to fail, then the app keeps running with no window and opens one later |
| `probe` | shared helpers: log file, process memory, a std-only async channel |

## tray

- `spike-tray`: interactive. Check that the icon shows in the tray or menu bar,
  close the window (the app keeps running), reopen it with the menu's
  "Show window" and with a left click on the icon, then pick "Quit".
- `spike-tray --self-test`: runs those steps itself and prints `SELF-TEST PASS`
  or `FAIL` (exit 1, or 2 on a 60 s timeout). On macOS it opens the real
  status-item menu and picks its items through `NSMenu`. On Windows and Linux it
  sends the commands into the channel directly, so the native menu still needs
  the interactive run there.
- Linux: run it in the cachyos Wayland session. With no StatusNotifierWatcher
  (GNOME without the AppIndicator extension) it logs `no tray icon`.

## soak

`SOAK_MINUTES=30 spike-soak`. It logs every 10 s and a `MINUTE n` line each
minute, and ends with a `SUMMARY {...}` JSON line. Record minute 5 and 30.
`SOAK_IMAGES` (400) and `SOAK_STEP` (1 tile per frame) change the load.
The 400 images live in memory the whole run (400 MiB of BGRA), so the figure to
compare is the growth between minutes, not the absolute value.

Windows, from an SSH session (a GUI process must start in the console session):

```
schtasks /create /tn turnout-soak /tr "cmd /c cd /d C:\spikes && set SPIKE_LOG_DIR=C:\spikes&& spike-soak.exe" /sc once /st 00:00 /it /ru <user>
schtasks /run /tn turnout-soak
```

## mbgl

`spike-mbgl` renders 100 z14 ORM tiles from `orm.sorlie.io` on `MBGL_WORKERS`
(2) threads while the window draws them. Exit 0 is a pass, 1 a failed tile,
3 a hang (no tile or no frame for 120 s). It needs network access and is built
from this checkout, because it includes `src-tauri/resources/orm`.

## openfail

`spike-openfail [popup|zero-size|huge|normal]`. `popup` (default) fails on
every OS. `zero-size` and `huge` show what an invalid size does. `normal` plus
a broken GPU environment on Linux shows the real-world failure:

```
VK_ICD_FILENAMES=/nonexistent __EGL_VENDOR_LIBRARY_FILENAMES=/nonexistent spike-openfail normal
```

It prints `SPIKE PASS` when `open_window` returned `Err`, the app then ran 5 s
with no window (timers and a TCP echo thread), and a normal window opened.
