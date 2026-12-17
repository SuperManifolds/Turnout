//! `orm-bench visibility [OUT_DIR] [--2x]`: whether one renderer of the full style,
//! with each option gate as a `global-state` visibility expression and switched
//! between option sets with `set_global_state` as the app's workers do, draws what
//! a renderer of the style specialized to each option set draws, and what the
//! switch costs.
//!
//! For each named view and a few URL option sets it renders `tiles()` with:
//! - a fresh renderer of the `specialize`d style (the reference), twice, to show
//!   the reference repeats exactly;
//! - a fresh renderer of `gates_to_visibility`'s style with the option set applied
//!   before its first render, which must match the reference exactly;
//! - one renderer of the visibility style switched through every option set, once
//!   in order and once in reverse, where at most [`MAX_DIFFERING_SHARE`] of a
//!   tile's pixels may differ from the reference;
//! - one renderer that loads each option set's specialized style in turn, as a
//!   control for the switch cost.
//!
//! A switched renderer's symbols can land a pixel away from the reference's or
//! stack in another order, depending on which tiles it drew before; its lines and
//! fills match exactly (with `VIS_NO_SYMBOLS` set, every symbol layer is dropped
//! and every render matches). It exits non-zero past the tolerance. With
//! `OUT_DIR` it saves each differing pair there as PNGs. `--2x` renders at pixel
//! ratio 2, as the preview's `@2x` tiles.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use maplibre_native::{GlobalStateValue, Image, ImageRenderer, Tile};
use serde_json::{json, Map, Value};

use crate::{localized, styled_renderer_at, tile_xy, STYLE};

/// Timed passes over the tiles once a renderer has drawn each one.
const STEADY_PASSES: usize = 3;
/// The share of a tile's pixels a switched render may draw differently.
const MAX_DIFFERING_SHARE: f64 = 0.01;
/// Option sets named after the URL options a copied NIMBY Rails layer carries.
const URL_OPTIONS: &[&str] = &[
    "tracks=maxspeed",
    "tracks=electrification&signals=electricity",
    "tracks=gauge&theme=dark",
    "tracks=usage&nimbyScale=140",
    "tracks=usage&date=1990",
    "tracks=speed&levels=underground",
];
/// Tiles across zooms: the main benchmark's points plus low-zoom overviews.
const POINTS: &[(f64, f64, u8)] = &[
    (51.512, 7.463, 8),
    (52.525, 13.369, 10),
    (51.507, -0.128, 12),
    (51.512, 7.463, 13),
    (51.512, 7.463, 14),
    (52.525, 13.369, 14),
    (52.525, 13.369, 15),
    (48.140, 11.560, 14),
    (47.378, 8.540, 15),
    (50.943, 6.958, 14),
    (48.876, 2.355, 14),
    (51.500, -0.120, 16),
];

pub(crate) fn tiles() -> Vec<(u8, u32, u32)> {
    POINTS
        .iter()
        .map(|&(lat, lon, z)| {
            let (x, y) = tile_xy(lat, lon, z);
            (z, x, y)
        })
        .collect()
}

/// Each named view's state (the defaults with its classic preset on top) and each
/// `URL_OPTIONS` state, labelled.
pub(crate) fn option_sets(defaults: &Map<String, Value>) -> Vec<(String, Map<String, Value>)> {
    let views = turnout_core::orm_presets::CLASSIC_PRESETS
        .iter()
        .map(|(label, _)| {
            let mut state = defaults.clone();
            state.extend(
                turnout_core::orm_presets::classic_state(label)
                    .into_iter()
                    .flatten(),
            );
            ((*label).to_owned(), state)
        });
    let urls = URL_OPTIONS.iter().map(|query| {
        (
            (*query).to_owned(),
            turnout_core::orm_url::decode(query, defaults),
        )
    });
    views.chain(urls).collect()
}

/// Pushes every option in `state` into `renderer`'s `global-state`, as the app does.
pub(crate) fn apply_state(renderer: &mut ImageRenderer<Tile>, state: &Map<String, Value>) {
    let mut style = renderer.style();
    for (key, value) in state {
        let resolved = match value {
            Value::String(s) => GlobalStateValue::String(s.clone()),
            Value::Bool(b) => GlobalStateValue::Bool(*b),
            Value::Number(n) => GlobalStateValue::Number(n.as_f64().unwrap_or(0.0)),
            Value::Null => GlobalStateValue::Null,
            Value::Array(items) => GlobalStateValue::StringList(
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            ),
            Value::Object(_) => continue,
        };
        style.set_global_state(key, resolved);
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn mean(samples: &[f64]) -> f64 {
    samples.iter().sum::<f64>() / samples.len().max(1) as f64
}

fn p50(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

fn timing(samples: &[f64]) -> Value {
    json!({ "n": samples.len(), "mean_ms": mean(samples), "p50_ms": p50(samples) })
}

/// One render and its time, or why it failed.
pub(crate) fn render(
    renderer: &mut ImageRenderer<Tile>,
    (z, x, y): (u8, u32, u32),
) -> (f64, Result<Image, String>) {
    let start = Instant::now();
    let result = renderer.render_tile(z, x, y);
    (ms(start), result.map_err(|e| format!("{e:?}")))
}

pub(crate) fn same_pixels(a: &Image, b: &Image) -> bool {
    a.as_image().as_raw() == b.as_image().as_raw()
}

/// Pixels that differ between two renders.
fn differing_pixels(a: &Image, b: &Image) -> usize {
    let (a, b) = (a.as_image().as_raw(), b.as_image().as_raw());
    if a.len() != b.len() {
        return a.len().max(b.len()) / 4;
    }
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(p, q)| p != q)
        .count()
}

fn pixel_count(img: &Image) -> usize {
    img.as_image().as_raw().len() / 4
}

fn save_pair(out: &Path, name: &str, reference: &Image, switched: &Image) {
    for (suffix, img) in [("a", reference), ("b", switched)] {
        let path = out.join(format!("{name}-{suffix}.png"));
        if let Err(e) = img.as_image().save(&path) {
            eprintln!("{}: {e}", path.display());
        }
    }
}

/// `STYLE`, without its symbol layers when `VIS_NO_SYMBOLS` is set.
fn base_style() -> &'static str {
    static BASE: OnceLock<String> = OnceLock::new();
    BASE.get_or_init(|| {
        if std::env::var_os("VIS_NO_SYMBOLS").is_none() {
            return STYLE.to_owned();
        }
        let mut style: Value = serde_json::from_str(STYLE).expect("valid style json");
        if let Some(layers) = style["layers"].as_array_mut() {
            layers.retain(|layer| layer["type"] != "symbol");
        }
        style.to_string()
    })
}

/// The specialized style for `state`, as the app loaded it per option set.
pub(crate) fn specialized(state: &Map<String, Value>) -> String {
    localized(&turnout_core::orm_style::specialize(base_style(), state))
}

/// The full style with each gate as a visibility expression, as the app loads it.
pub(crate) fn with_visibility(_: &Map<String, Value>) -> String {
    localized(&turnout_core::orm_style::gates_to_visibility(base_style()))
}

/// An option set's renders and timings from a fresh renderer.
struct Reference {
    pixels: Vec<Image>,
    load_ms: f64,
    first_pass: Vec<f64>,
    steady: Vec<f64>,
    stable: bool,
}

fn reference(
    source: &str,
    state: &Map<String, Value>,
    tiles: &[(u8, u32, u32)],
    pixel_ratio: f32,
) -> Result<Reference, String> {
    let start = Instant::now();
    let mut renderer = styled_renderer_at(source, pixel_ratio)?;
    apply_state(&mut renderer, state);
    let load_ms = ms(start);
    let mut pixels = Vec::with_capacity(tiles.len());
    let mut first_pass = Vec::with_capacity(tiles.len());
    for &tile in tiles {
        let (t, img) = render(&mut renderer, tile);
        first_pass.push(t);
        pixels.push(img?);
    }
    let mut steady = Vec::new();
    let mut stable = true;
    for _ in 0..STEADY_PASSES {
        for (i, &tile) in tiles.iter().enumerate() {
            let (t, img) = render(&mut renderer, tile);
            steady.push(t);
            stable &= same_pixels(&img?, &pixels[i]);
        }
    }
    Ok(Reference {
        pixels,
        load_ms,
        first_pass,
        steady,
        stable,
    })
}

/// Each option set's renders and timings from a fresh renderer of `source(state)`.
fn references_for(
    sets: &[(String, Map<String, Value>)],
    tiles: &[(u8, u32, u32)],
    source: fn(&Map<String, Value>) -> String,
    pixel_ratio: f32,
) -> Option<Vec<Reference>> {
    sets.iter()
        .map(|(label, state)| {
            reference(&source(state), state, tiles, pixel_ratio)
                .map_err(|e| eprintln!("{label}: render failed: {e}"))
                .ok()
        })
        .collect()
}

/// The renders in `got` that differ from `expected`.
fn compare_sets(
    sets: &[(String, Map<String, Value>)],
    tiles: &[(u8, u32, u32)],
    got: &[Reference],
    expected: &[Reference],
) -> Vec<Value> {
    let mut mismatches = Vec::new();
    for ((label, _), (got, expected)) in sets.iter().zip(got.iter().zip(expected)) {
        for (i, &(z, x, y)) in tiles.iter().enumerate() {
            if same_pixels(&got.pixels[i], &expected.pixels[i]) {
                continue;
            }
            mismatches.push(json!({
                "set": label, "tile": format!("{z}/{x}/{y}"),
                "differing_px": differing_pixels(&expected.pixels[i], &got.pixels[i]),
            }));
        }
    }
    mismatches
}

/// Switches a renderer to an option set.
type Switch = fn(&mut ImageRenderer<Tile>, &Map<String, Value>) -> Result<(), String>;

/// Switches by loading the specialized style for `state` into the same renderer.
fn reload(renderer: &mut ImageRenderer<Tile>, state: &Map<String, Value>) -> Result<(), String> {
    renderer
        .load_style_from_json_str(specialized(state))
        .wait()
        .map_err(|e| e.to_string())?;
    apply_state(renderer, state);
    Ok(())
}

/// A way to switch one renderer between option sets: its name, the style it
/// starts from, the switch, and whether its renders are held to the tolerance.
struct Strategy {
    name: &'static str,
    source: fn(&Map<String, Value>) -> String,
    switch: Switch,
    gated: bool,
}

const STRATEGIES: &[Strategy] = &[
    Strategy {
        name: "set_global_state",
        source: with_visibility,
        // By `global-state` alone, as the app's workers switch.
        switch: |renderer, state| {
            apply_state(renderer, state);
            Ok(())
        },
        gated: true,
    },
    Strategy {
        name: "reload_specialized_style",
        source: specialized,
        switch: reload,
        gated: false,
    },
];

/// Timings and differing renders of one pass of a switched renderer over every
/// option set in `order`.
#[derive(Default)]
struct SwitchRun {
    switch_ms: Vec<f64>,
    first_pass: Vec<f64>,
    steady: Vec<f64>,
    differing_px: Vec<usize>,
    over_tolerance: Vec<Value>,
    failures: Vec<String>,
}

struct SwitchPass<'a> {
    sets: &'a [(String, Map<String, Value>)],
    references: &'a [Reference],
    tiles: &'a [(u8, u32, u32)],
    out: Option<&'a Path>,
}

impl SwitchPass<'_> {
    fn run(
        &self,
        renderer: &mut ImageRenderer<Tile>,
        switch: Switch,
        order: &[usize],
    ) -> SwitchRun {
        let mut run = SwitchRun::default();
        for &set in order {
            let (label, state) = &self.sets[set];
            let start = Instant::now();
            if let Err(e) = switch(renderer, state) {
                run.failures.push(format!("{label}: switch failed: {e}"));
                continue;
            }
            let switch_ms = ms(start);
            for pass in 0..=STEADY_PASSES {
                for (i, &tile) in self.tiles.iter().enumerate() {
                    let (t, img) = render(renderer, tile);
                    match (pass, i) {
                        (0, 0) => run.switch_ms.push(switch_ms + t),
                        (0, _) => run.first_pass.push(t),
                        _ => run.steady.push(t),
                    }
                    match img {
                        Ok(img) => self.compare(&mut run, set, pass, order[0], i, &img),
                        Err(e) => run.failures.push(format!("{label} {tile:?}: {e}")),
                    }
                }
            }
        }
        run
    }

    fn compare(
        &self,
        run: &mut SwitchRun,
        set: usize,
        pass: usize,
        first: usize,
        i: usize,
        img: &Image,
    ) {
        let expected = &self.references[set].pixels[i];
        if same_pixels(img, expected) {
            return;
        }
        let differing = differing_pixels(expected, img);
        run.differing_px.push(differing);
        let (z, x, y) = self.tiles[i];
        if differing as f64 > MAX_DIFFERING_SHARE * pixel_count(expected) as f64 {
            run.over_tolerance.push(json!({
                "set": self.sets[set].0, "tile": format!("{z}/{x}/{y}"), "pass": pass, "differing_px": differing,
            }));
        }
        if let Some(dir) = self.out {
            save_pair(
                dir,
                &format!("{set}-{z}-{x}-{y}-r{first}-p{pass}"),
                expected,
                img,
            );
        }
    }
}

pub fn visibility_check(out: Option<&Path>, pixel_ratio: f32) -> bool {
    let defaults = turnout_core::orm_style::default_state(STYLE).expect("valid style json");
    let sets = option_sets(&defaults);
    let tiles = tiles();

    // The first pass fills the ambient cache, so no later render waits on the
    // network, and serves as a second instance to compare the references against.
    let Some(first) = references_for(&sets, &tiles, specialized, pixel_ratio) else {
        return false;
    };
    let Some(references) = references_for(&sets, &tiles, specialized, pixel_ratio) else {
        return false;
    };
    let Some(fresh) = references_for(&sets, &tiles, with_visibility, pixel_ratio) else {
        return false;
    };
    let instance_mismatches = compare_sets(&sets, &tiles, &first, &references);
    let fresh_mismatches = compare_sets(&sets, &tiles, &fresh, &references);
    let mut ok = instance_mismatches.is_empty() && fresh_mismatches.is_empty();

    let forward: Vec<usize> = (0..sets.len()).collect();
    let reverse: Vec<usize> = forward.iter().rev().copied().collect();
    let mut strategies = Vec::new();
    for strategy in STRATEGIES {
        let start = Instant::now();
        let mut renderer = match styled_renderer_at(&(strategy.source)(&defaults), pixel_ratio) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{}: style failed to load: {e}", strategy.name);
                return false;
            }
        };
        apply_state(&mut renderer, &defaults);
        let load_ms = ms(start);
        let pass = SwitchPass {
            sets: &sets,
            references: &references,
            tiles: &tiles,
            out: out.filter(|_| strategy.gated),
        };
        let runs = [
            pass.run(&mut renderer, strategy.switch, &forward),
            pass.run(&mut renderer, strategy.switch, &reverse),
        ];
        let times = |pick: fn(&SwitchRun) -> &Vec<f64>| -> Vec<f64> {
            runs.iter()
                .flat_map(|run| pick(run).iter().copied())
                .collect()
        };
        let differing: Vec<usize> = runs
            .iter()
            .flat_map(|r| r.differing_px.iter().copied())
            .collect();
        let over: Vec<&Value> = runs.iter().flat_map(|r| &r.over_tolerance).collect();
        let failures: Vec<&String> = runs.iter().flat_map(|r| &r.failures).collect();
        if strategy.gated {
            ok &= over.is_empty() && failures.is_empty();
        }
        strategies.push(json!({
            "strategy": strategy.name,
            "gated": strategy.gated,
            "load_ms": load_ms,
            "renders": runs.iter().map(|r| r.switch_ms.len() + r.first_pass.len() + r.steady.len()).sum::<usize>(),
            "differing_renders": differing.len(),
            "max_differing_px": differing.iter().max(),
            "over_tolerance": over,
            "first_render_after_switch": timing(&times(|r| &r.switch_ms)),
            "rest_of_first_pass": timing(&times(|r| &r.first_pass)),
            "steady": timing(&times(|r| &r.steady)),
            "failures": failures,
        }));
    }

    let summary = |refs: &[Reference]| {
        json!({
            "load_ms": timing(&refs.iter().map(|r| r.load_ms).collect::<Vec<_>>()),
            "load_and_first_tile": timing(&refs.iter().map(|r| r.load_ms + r.first_pass[0]).collect::<Vec<_>>()),
            "first_pass": timing(&refs.iter().flat_map(|r| r.first_pass.iter().copied()).collect::<Vec<_>>()),
            "steady": timing(&refs.iter().flat_map(|r| r.steady.iter().copied()).collect::<Vec<_>>()),
            "unstable_sets": refs.iter().zip(&sets).filter(|(r, _)| !r.stable).map(|(_, (label, _))| label).collect::<Vec<_>>(),
        })
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "pixel_ratio": pixel_ratio,
            "tile_px": references.first().and_then(|r| r.pixels.first()).map(pixel_count),
            "max_differing_share": MAX_DIFFERING_SHARE,
            "sets": sets.len(),
            "tiles": tiles.len(),
            "fresh_specialized": summary(&references),
            "fresh_visibility": summary(&fresh),
            "specialized_instance_mismatches": instance_mismatches,
            "fresh_visibility_mismatches": fresh_mismatches,
            "strategies": strategies,
            "ok": ok,
        }))
        .unwrap_or_default()
    );
    ok
}
