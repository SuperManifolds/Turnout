# Contributing to Turnout

Thank you for your interest in contributing to Turnout! This document provides guidelines and instructions for contributing.

## Getting Started

### Prerequisites

- **Rust**: the version pinned in `rust-toolchain.toml` (rustup installs it on the first `cargo` run)
- **A C++ toolchain with CMake and Ninja**: the overlay renderer builds [maplibre-native](https://github.com/maplibre/maplibre-native) from source
- **System libraries**, as CI installs them (`.github/workflows/ci.yml`):
  - macOS: Xcode command line tools, then `brew install ninja webp jpeg-turbo libpng`
  - Windows: Visual Studio 2022 C++ build tools, Ninja, and `git config --system core.longpaths true`
  - Linux (Debian/Ubuntu): `libfontconfig1-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libvulkan1 mesa-vulkan-drivers cmake pkg-config libcurl4-openssl-dev libuv1-dev libpng-dev libjpeg-turbo8-dev libwebp-dev libicu-dev libgl1-mesa-dev libegl1-mesa-dev glslang-dev glslang-tools`

### Development Setup

1. **Install Rust**

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

2. **Fork and Clone**

```bash
# Fork the repository on GitHub, then clone your fork
git clone https://github.com/YOUR_USERNAME/turnout.git
cd turnout
```

3. **Run the App**

```bash
cargo run -p turnout-app
```

The first build compiles maplibre-native's C++ core and takes a while; later
builds reuse it.

The `.nrclip` CLI tools live on the `archive/nrclip-tools` branch.

## Development Workflow

### macOS CI

CI runs the macOS tests on `agent-mac` for pushes, manual runs and pull
requests from branches in this repository. Fork pull requests run the same
tests on GitHub's `macos-latest`. The job compares the PR head repository
with `github.repository` before selecting the self-hosted runner.

Keep approval required for all external contributors. Check every workflow
change before approving a fork run: a PR can change the runner selection or
add a workflow. Never approve one that sends fork code to `agent-mac`.

### Code Quality

Before submitting changes, ensure your code passes quality checks:

```bash
# Check for compilation errors
cargo check

# Run clippy (treat warnings as errors)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p turnout-app --features test-support,driver --all-targets --locked -- -D warnings

# Run the tests (the app's UI tests need the test-support feature)
cargo test --workspace --locked
cargo test -p turnout-app --features test-support --locked
```

`AGENTS.md` describes how to check UI changes: headless tests, pixel snapshots,
and the gpui-kit driver for screenshots of a real window.

### Code Style

This project follows the Rust conventions outlined in `AGENTS.md`:

- Run `cargo check` and `cargo clippy` after making changes
- Avoid excessive nesting (prefer early returns, extract helper functions)
- Keep functions small and focused on a single responsibility
- Follow Rust naming conventions and idiomatic patterns
- Use constants at the top of files for magic numbers, colors, dimensions, etc.
- Prefer declarative over imperative code (iterators, functional patterns)
- Keep model code out of views (it goes in `core/` or `crates/turnout-backend`)
- Do not use `_` prefixes or `#[allow(dead_code)]` to silence warnings — remove unused code
- Take colours from the theme and sizes from constants, never literals in the element tree

## Making Changes

### Branch Naming

Create a branch using the format: `githubusername/<issue-id>-description`

```bash
git checkout -b yourname/123-add-station-filtering
# or for bug fixes
git checkout -b yourname/456-fix-junction-topology
```

### Commit Messages

Write clear, professional commit messages that focus on what changed and why. Use conventional commit style when appropriate:

- `feat:` — New feature
- `fix:` — Bug fix
- `refactor:` — Code refactoring
- `docs:` — Documentation changes
- `chore:` — Maintenance tasks

### Pull Requests

1. **Ensure code is clean**
   - Run the clippy and test commands above

2. **Push your changes**

```bash
git push origin yourname/123-your-branch-name
```

3. **Open a Pull Request** with a clear description of changes

## Project Structure

```
turnout/
├── core/                   # Core library (no I/O, no UI)
│   └── src/
│       ├── geo.rs          # Tile and Web Mercator math
│       ├── kml.rs          # KML/KMZ overlays
│       ├── orm_*.rs        # OpenRailwayMap style, URL options, presets, levels
│       └── tile_*.rs       # Map preview tile cover, plan and memory budget
├── crates/
│   ├── turnout-app/        # The GPUI app (binary `turnout-tauri`)
│   │   ├── src/ui/         # Views: rail overlay, map sources, settings, help, get started
│   │   ├── src/map/        # The map preview
│   │   ├── examples/       # Single views with fake data, for screenshots
│   │   └── tests/          # Pixel snapshots
│   ├── turnout-backend/    # Tile servers, ORM renderer, overlay sources
│   ├── turnout-settings/   # The settings store (settings.json)
│   └── turnout-updater/    # Self-update through the release's latest.json
├── packaging/              # Linux desktop file, bundling helpers
└── scripts/                # Style builds, memory measurement
```

## Reporting Issues

- Include as much detail as possible
- For overlay issues, include the ORM link and a screenshot

## Questions?

If you have questions about contributing, feel free to open an issue.
