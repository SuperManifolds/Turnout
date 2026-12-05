//! `orm-bench visibility-impact OUT_DIR`: how visible the switch differences of a
//! shared `global-state` renderer are.
//!
//! Seams: renders a 3x3 block of adjacent tiles in a signal-dense area for the
//! Signals view and one URL option set, once with a shared renderer that rendered
//! the block under every other option set first and once with a fresh specialized
//! renderer, and saves every tile as `seam-{set}-{kind}-{col}-{row}.png` for
//! stitching.
//!
//! History: renders one tile after a switch with different renders before it, and
//! prints each render's pixel hash.

use std::path::Path;

use maplibre_native::{Image, ImageRenderer, Tile};
use serde_json::{json, Map, Value};

use crate::visibility::{
    apply_state, option_sets, render, same_pixels, specialized, with_visibility,
};
use crate::{fnv1a, styled_renderer, tile_xy, FNV_OFFSET, STYLE};

/// Köln Hbf at z15, a dense signal area.
const BLOCK_CENTRE: (f64, f64, u8) = (50.943, 6.958, 15);
const SEAM_SETS: [&str; 2] = ["Signals", "tracks=electrification&signals=electricity"];
const HISTORY_REPEATS: usize = 3;
const HISTORY_TOGGLES: usize = 4;

fn block() -> Vec<(u8, u32, u32)> {
    let (lat, lon, z) = BLOCK_CENTRE;
    let (cx, cy) = tile_xy(lat, lon, z);
    (0..3)
        .flat_map(|row| (0..3).map(move |col| (z, cx + col - 1, cy + row - 1)))
        .collect()
}

fn hash(img: &Image) -> String {
    format!("{:016x}", fnv1a(FNV_OFFSET, img.as_image().as_raw()))
}

fn renders(
    renderer: &mut ImageRenderer<Tile>,
    tiles: &[(u8, u32, u32)],
) -> Result<Vec<Image>, String> {
    tiles.iter().map(|&tile| render(renderer, tile).1).collect()
}

fn save(out: &Path, name: &str, img: &Image) {
    let path = out.join(format!("{name}.png"));
    if let Err(e) = img.as_image().save(&path) {
        eprintln!("{}: {e}", path.display());
    }
}

/// A shared visibility renderer at the defaults.
fn shared(defaults: &Map<String, Value>) -> Result<ImageRenderer<Tile>, String> {
    let mut renderer = styled_renderer(&with_visibility(defaults))?;
    apply_state(&mut renderer, defaults);
    Ok(renderer)
}

fn fresh_render(state: &Map<String, Value>, tile: (u8, u32, u32)) -> Result<Image, String> {
    let mut renderer = styled_renderer(&specialized(state))?;
    apply_state(&mut renderer, state);
    render(&mut renderer, tile).1
}

/// Renders the block for every set in `SEAM_SETS` both ways and saves the tiles.
fn seams(
    sets: &[(String, Map<String, Value>)],
    defaults: &Map<String, Value>,
    out: &Path,
) -> Result<Value, String> {
    let tiles = block();
    let mut result = Vec::new();
    for target in SEAM_SETS {
        let (index, (_, state)) = sets
            .iter()
            .enumerate()
            .find(|(_, (label, _))| label == target)
            .ok_or_else(|| format!("no option set {target}"))?;
        let mut renderer = shared(defaults)?;
        for (_, other) in sets.iter().filter(|(label, _)| label != target) {
            apply_state(&mut renderer, other);
            renders(&mut renderer, &tiles)?;
        }
        apply_state(&mut renderer, state);
        let switched = renders(&mut renderer, &tiles)?;
        let mut fresh = styled_renderer(&specialized(state))?;
        apply_state(&mut fresh, state);
        let fresh = renders(&mut fresh, &tiles)?;
        for (i, (s, f)) in switched.iter().zip(&fresh).enumerate() {
            let (col, row) = (i % 3, i / 3);
            save(out, &format!("seam-{index}-switched-{col}-{row}"), s);
            save(out, &format!("seam-{index}-fresh-{col}-{row}"), f);
        }
        let differing = switched
            .iter()
            .zip(&fresh)
            .filter(|(s, f)| !same_pixels(s, f))
            .count();
        result.push(json!({ "set": target, "index": index, "differing_tiles": differing }));
    }
    Ok(Value::Array(result))
}

/// Renders `tile` after switching from `from` to `to`, with `before` rendered under
/// `from` first, on a fresh shared renderer.
fn after_history(
    defaults: &Map<String, Value>,
    from: &Map<String, Value>,
    to: &Map<String, Value>,
    before: &[(u8, u32, u32)],
    tile: (u8, u32, u32),
) -> Result<String, String> {
    let mut renderer = shared(defaults)?;
    apply_state(&mut renderer, from);
    renders(&mut renderer, before)?;
    apply_state(&mut renderer, to);
    Ok(hash(&render(&mut renderer, tile).1?))
}

/// How `tile`'s render after a switch from `from` to `to` depends on what the
/// renderer drew before.
fn history(
    defaults: &Map<String, Value>,
    (from_label, from): (&str, &Map<String, Value>),
    (to_label, to): (&str, &Map<String, Value>),
    tile: (u8, u32, u32),
) -> Result<Value, String> {
    let spike = crate::visibility::tiles();
    let reversed: Vec<_> = spike.iter().rev().copied().collect();
    let expected = hash(&fresh_render(to, tile)?);
    let repeats: Vec<String> = (0..HISTORY_REPEATS)
        .map(|_| after_history(defaults, from, to, &spike, tile))
        .collect::<Result<_, _>>()?;
    let variants = [
        ("spike_tiles", spike.clone()),
        ("spike_tiles_reversed", reversed),
        ("block_tiles", block()),
        ("only_the_tile", vec![tile]),
        ("nothing", Vec::new()),
    ];
    let mut by_history = Map::new();
    for (name, before) in variants {
        by_history.insert(
            name.to_owned(),
            json!(after_history(defaults, from, to, &before, tile)?),
        );
    }
    let mut renderer = shared(defaults)?;
    let mut toggles = Vec::new();
    for _ in 0..HISTORY_TOGGLES {
        apply_state(&mut renderer, from);
        render(&mut renderer, tile).1?;
        apply_state(&mut renderer, to);
        toggles.push(hash(&render(&mut renderer, tile).1?));
    }
    let (z, x, y) = tile;
    Ok(json!({
        "tile": format!("{z}/{x}/{y}"),
        "from": from_label,
        "to": to_label,
        "fresh": expected,
        "same_sequence_repeated": repeats,
        "by_history": by_history,
        "toggled_in_one_renderer": toggles,
    }))
}

pub fn visibility_impact(out: &Path) -> bool {
    let defaults = turnout_core::orm_style::default_state(STYLE).expect("valid style json");
    let sets = option_sets(&defaults);
    let state = |label: &str| -> Option<&Map<String, Value>> {
        sets.iter().find(|(l, _)| l == label).map(|(_, s)| s)
    };
    let (Some(infrastructure), Some(speed), Some(signals)) =
        (state("Infrastructure"), state("Speed"), state("Signals"))
    else {
        eprintln!("missing a named view");
        return false;
    };
    let centre = block()[4];
    let speed_tile = {
        let (x, y) = tile_xy(52.525, 13.369, 14);
        (14, x, y)
    };
    let result = (|| -> Result<Value, String> {
        // Fill the ambient cache before anything is compared.
        for (_, s) in &sets {
            let mut renderer = styled_renderer(&specialized(s))?;
            apply_state(&mut renderer, s);
            renders(&mut renderer, &block())?;
        }
        Ok(json!({
            "seams": seams(&sets, &defaults, out)?,
            "history": [
                history(&defaults, ("defaults", &defaults), ("Signals", signals), centre)?,
                history(&defaults, ("Infrastructure", infrastructure), ("Speed", speed), speed_tile)?,
            ],
        }))
    })();
    match result {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
            true
        }
        Err(e) => {
            eprintln!("{e}");
            false
        }
    }
}
