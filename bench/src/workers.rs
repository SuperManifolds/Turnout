//! `orm-bench workers TILES_FILE N [HOLD_SECS]`: what N render workers cost, each
//! with one renderer of the default style at pixel ratio 1, as the app's workers
//! hold for NIMBY Rails tiles. Glyph ranges Turnout doesn't bundle are filled with
//! empty PBFs, as the app materializes them, so labels in other scripts (the Tokyo
//! tiles of the S2 list) render instead of waiting on a missing file.
//!
//! `TILES_FILE` lists one `z x y` tile per line (`scripts/measure_memory.py tiles`
//! writes the S2 list). The bench prints one JSON line per phase and holds each
//! phase for `HOLD_SECS` so an outside sampler (`footprint`, `smaps_rollup`) can
//! read the process between them:
//! - `idle`: before any renderer exists;
//! - `rendered`: after a warm pass that fetches every source tile once, split
//!   across the workers, and [`TIMED_PASSES`] timed passes over the list, with
//!   every renderer still alive. It reports the timed tiles per second.

use std::io::Write;
use std::path::Path;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::{ORM_BASE, STYLE_SOURCE_BASE, glyphs_dir, specialized_style, tile_renderer};

/// Timed passes over the tile list once the warm pass has fetched its sources.
const TIMED_PASSES: usize = 3;
/// How long each phase is held when no `HOLD_SECS` is given.
const DEFAULT_HOLD_SECS: u64 = 20;

/// Renders and failures of one pass, summed over the workers.
#[derive(Default)]
struct PassCount {
    rendered: AtomicUsize,
    failed: AtomicUsize,
}

/// Reads `z x y` lines from `path`, skipping blank lines and `#` comments.
fn read_tiles(path: &Path) -> Result<Vec<(u8, u32, u32)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                [z, x, y] => Ok((
                    z.parse().map_err(|e| format!("{line}: {e}"))?,
                    x.parse().map_err(|e| format!("{line}: {e}"))?,
                    y.parse().map_err(|e| format!("{line}: {e}"))?,
                )),
                _ => Err(format!("expected `z x y`, got {line:?}")),
            }
        })
        .collect()
}

/// Prints one phase line and flushes it, so a reader of the pipe sees it at once.
fn report(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

/// Renders `tiles` `passes` times, each tile taken by whichever worker is free.
fn render_shared(
    renderer: &mut maplibre_native::ImageRenderer<maplibre_native::Tile>,
    tiles: &[(u8, u32, u32)],
    passes: usize,
    next: &AtomicUsize,
    count: &PassCount,
) {
    loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        if i >= tiles.len() * passes {
            return;
        }
        let (z, x, y) = tiles[i % tiles.len()];
        let counter = if renderer.render_tile(z, x, y).is_ok() {
            &count.rendered
        } else {
            &count.failed
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Runs the bench and returns whether every timed render succeeded.
pub(crate) fn workers_bench(tiles_file: &Path, workers: usize, hold: Option<u64>) -> bool {
    let tiles = match read_tiles(tiles_file) {
        Ok(tiles) if !tiles.is_empty() => tiles,
        Ok(_) => {
            eprintln!("{}: no tiles", tiles_file.display());
            return false;
        }
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    let hold = Duration::from_secs(hold.unwrap_or(DEFAULT_HOLD_SECS));
    let glyphs = match glyphs_dir("workers", true) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("glyphs: {e}");
            return false;
        }
    };
    let style = specialized_style()
        .replace(
            &format!("{STYLE_SOURCE_BASE}/font/"),
            &format!("file://{}/", glyphs.display()),
        )
        .replace(STYLE_SOURCE_BASE, ORM_BASE);
    report(&format!(
        "{{\"phase\":\"idle\",\"workers\":{workers},\"tiles\":{}}}",
        tiles.len()
    ));
    std::thread::sleep(hold);

    // Workers meet at `start` once built, at `warmed` after the warm pass, at
    // `timed` after the timed passes, and at `release` once the hold is over.
    let start = Barrier::new(workers + 1);
    let warmed = Barrier::new(workers + 1);
    let timed = Barrier::new(workers + 1);
    let release = Barrier::new(workers + 1);
    let (warm_next, timed_next) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (warm_count, timed_count) = (PassCount::default(), PassCount::default());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut renderer = tile_renderer();
                renderer.load_style_from_json_str(&style);
                start.wait();
                render_shared(&mut renderer, &tiles, 1, &warm_next, &warm_count);
                warmed.wait();
                render_shared(
                    &mut renderer,
                    &tiles,
                    TIMED_PASSES,
                    &timed_next,
                    &timed_count,
                );
                timed.wait();
                release.wait();
            });
        }
        let built = Instant::now();
        start.wait();
        warmed.wait();
        let warm_secs = built.elapsed().as_secs_f64();
        let wall = Instant::now();
        timed.wait();
        let wall_s = wall.elapsed().as_secs_f64();
        let rendered = timed_count.rendered.load(Ordering::Relaxed);
        report(&format!(
            "{{\"phase\":\"rendered\",\"workers\":{workers},\"tiles\":{},\"warm_secs\":{warm_secs:.2},\"warm_failed\":{},\"timed_renders\":{rendered},\"timed_failed\":{},\"tiles_per_sec\":{:.1}}}",
            tiles.len(),
            warm_count.failed.load(Ordering::Relaxed),
            timed_count.failed.load(Ordering::Relaxed),
            rendered as f64 / wall_s,
        ));
        std::thread::sleep(hold);
        release.wait();
    });
    let _ = std::fs::remove_dir_all(&glyphs);
    timed_count.failed.load(Ordering::Relaxed) == 0
}
