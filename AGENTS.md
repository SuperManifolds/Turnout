# Claude Code Preferences

## Git Commits

- Write clear, professional commit messages that focus on what changed and why
- Use conventional commit style when appropriate

## Communication Style

- Be concise and direct
- Avoid unnecessary preamble or postamble

## Code Changes

- Always run `cargo check` and `cargo clippy` after making code changes (cargo clippy --all-targets -- -D warnings)
- When asked to commit, create a clear commit message without asking for confirmation
- Focus on the technical implementation rather than over-explaining what was done
- When implementing a new utility function make sure it is not already implemented elsewhere in the code base

## Rust Code Quality

- Avoid excessive nesting in functions (prefer early returns, extract helper functions)
- Do not silence clippy warnings without expressed consent, address the problem instead
- Keep functions small and focused on a single responsibility
- Follow Rust naming conventions and idiomatic patterns
- Structure the project according to Rust conventions (proper module organization, appropriate use of traits, etc.)
- Address clippy warnings and suggestions when they improve code quality. Do not attempt to silence a lint warning without asking.
- When making a change to existing code that will negatively affect time complexity you must request permission.
- Use constants at the top of the file for magic numbers or layout and style choices like color, width, spacing, etc.
- Prefer declarative over imperative code when sensible (use iterators, functional patterns, etc.)
- Avoid unnecessary suffixes to files or structs like 'view', 'component', 'manager', etc.
- Do not create a new version of an existing function if it makes the old function redundant, just modify the existing function
- Do not use `_` prefixes or `#[allow(dead_code)]` to silence unused code warnings - just remove code that is no longer used

## Verifying UI changes yourself

The app is native GPUI (`crates/turnout-app`), so there is no browser to drive.
Pick the cheapest tier that shows what you changed:

1. Headless tests (every OS, CI). `#[gpui::test]` and `#[gpui_kit::test]` tests
   find elements by id or label, click and type, and check state, for example
   that Copy puts the frozen URL on the clipboard or that closing the window
   keeps the app running. Most `ui::*` tests sit behind the `test-support`
   feature, which plain `cargo test --workspace` doesn't turn on:
   `cargo test -p turnout-app --features test-support --locked`.
2. Pixel snapshots (macOS locally, Linux CI). `tests/snapshots.rs` draws the map
   from fixture tiles through GPUI's offscreen renderer (Metal on macOS, wgpu on
   Linux) and checks pixel colours. It runs in the command above and writes
   its images to `target/tmp/snapshots/`; read them back to look at them.
   Windows has no offscreen renderer and skips it.
3. The gpui-kit driver on a real window (macOS). It sends input and takes
   screenshots in-process: it doesn't move the pointer or take the foreground.
   It starts only in a debug build with the `driver` feature and
   `GPUI_KIT_DRIVER` set. Commands go one per line on stdin and each gets a
   one-line JSON reply, which should say `"ok":true`.
   - One view with fake data, from `crates/turnout-app/examples/*.rs` (`map`,
     `rail`, `settings`, `help`, `get_started`; each file's header lists its
     options). `settings`, `help` and `get_started` need `test-support` for
     their fakes:
     `printf 'click label:"Graphics card"\nscreenshot /tmp/turnout/settings.png\nquit\n' | GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --example settings --features test-support,driver`
   - The whole app with the real backend (tile servers, settings file, tray).
     Build first, then run the binary with a scratch `HOME` (setting `HOME`
     on `cargo run` itself hides rustup's toolchains from cargo):
     `cargo build -p turnout-app --features driver`, then
     `printf 'windows\nscreenshot /tmp/turnout/main.png\nquit\n' | HOME="$(mktemp -d)" GPUI_KIT_DRIVER=stdin GPUI_KIT_DRIVER_SIZE=1280x800 target/debug/turnout-tauri`
   - Commands: `windows`, `find label:Save`, `click label:Copy` or
     `click id:rail-copy-link` or `click 600 400`, `drag 600 400 to 300 400
     duration=400ms`, `scroll 600 400 0 -240`, `type <text>`, `key enter`,
     `wait 500`, `resize 1280 800`, `appearance dark`, `screenshot <abs>.png`,
     `quit`.

Gotchas:
- The full app binds the fixed ports (17854, 17972, the group ports) and reads
  and writes `settings.json` under the data folder. Run it with a scratch
  `HOME` as above so it doesn't touch your real store, and only when no other
  Turnout (or `cargo test`'s endpoint tests) holds the ports:
  `lsof -iTCP -sTCP:LISTEN | rg 178`. A second instance asks the running one
  to show its window and exits, so it never reaches the driver.
- Quote a label with spaces: `click label:"Graphics card"`. Unquoted, the
  second word is read as an option and the command fails.
- Screenshot paths are absolute and must end in `.png`; create the folder first.
- Release builds ignore `GPUI_KIT_DRIVER`, and release builds never enable the
  `driver` feature.
- Driver screenshots need GPUI's offscreen renderer: Metal on macOS, wgpu on
  Linux (unproven on real Linux windows). Windows has none. On macOS,
  `peekaboo see --window-id <id> --no-elements --path <abs.png>` is the fallback.
- Backend-only changes need no UI: run the app and curl the tile URLs, or
  `cargo test -p turnout-backend --test endpoints -- --test-threads=1`.
- Memory: `python3 scripts/measure_memory.py run --app target/release/turnout-tauri --scenario S1,S5 --scratch-home --pan http --out <file>.json`
  on a release build. The owner's ceiling: S5's steady state (p50) under
  500 MB and brief render peaks under about 600 MB.

## Components
- Keep model code out of views. It goes in `core/` (no I/O) or `crates/turnout-backend`.
- A view reaches the backend through its module's seam trait (`ui/*/seam.rs`,
  `ui/*/backend.rs`), which has a fake for tests and examples.
- Avoid large amounts of code inside event handlers, extract it into functions
- Give interactive elements ids so tests and the driver can find them.
- Take colours from the theme (`cx.theme()`) and sizes from constants, never
  literals in the element tree.
