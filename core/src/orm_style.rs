//! The ORM style's `global-state` options: their defaults, and specializing the
//! style to one set of option values.
//!
//! The `OpenRailwayMap` style is one style driven by a `state` block: a track mode
//! plus per-option toggles (stations, signals, POIs, platforms, lifecycle filters,
//! ...). Upstream gates most layers on those options through `layout.visibility`.
//! maplibre-native only accepts a literal visibility, so the style build moves each
//! gate into the layer's metadata under [`VISIBLE_KEY`], and [`specialize`] drops
//! the layers the current options hide before a renderer loads the style. A hidden
//! layer left in the style would still evaluate its filter for every feature, which
//! is most of a tile's render time.

use serde::Deserialize;
use serde_json::{Map, Value};

/// Layer metadata key holding the layer's option gate, an expression over
/// `global-state` that is true when the layer draws. Written by
/// `scripts/build_orm_style.py` (`VISIBLE_METADATA_KEY`).
pub const VISIBLE_KEY: &str = "turnout:visible";

#[derive(Deserialize)]
struct StyleState {
    #[serde(default)]
    state: Map<String, Value>,
}

/// The default value of every option the style's `state` block declares.
///
/// # Errors
/// When `style_json` is not a style.
pub fn default_state(style_json: &str) -> serde_json::Result<Map<String, Value>> {
    let style: StyleState = serde_json::from_str(style_json)?;
    Ok(style
        .state
        .into_iter()
        .filter_map(|(key, decl)| Some((key, decl.get("default")?.clone())))
        .collect())
}

/// `style_json` for the option values in `state`: each layer whose gate evaluates
/// false is dropped, each whose gate evaluates true loses it, and the sources no
/// remaining layer uses are dropped. A gate that can't be evaluated (an option
/// missing from `state`, or an operator outside [`evaluate`]'s set) moves into the
/// layer's filter, where the renderer evaluates it per feature. Input that isn't a
/// style comes back unchanged, as does a style without gates.
#[must_use]
pub fn specialize(style_json: &str, state: &Map<String, Value>) -> String {
    let Ok(mut style) = serde_json::from_str::<Value>(style_json) else {
        return style_json.to_owned();
    };
    let Some(layers) = style.get_mut("layers").and_then(Value::as_array_mut) else {
        return style_json.to_owned();
    };
    layers.retain_mut(|layer| apply_gate(layer, state));
    prune_unused_sources(&mut style);
    style.to_string()
}

/// Applies `layer`'s gate for `state` and returns whether the layer stays.
fn apply_gate(layer: &mut Value, state: &Map<String, Value>) -> bool {
    let Some(gate) = take_gate(layer) else {
        return true;
    };
    if let Some(Value::Bool(shown)) = evaluate(&gate, state) {
        return shown;
    }
    let filter = match layer.get_mut("filter").map(Value::take) {
        Some(existing) => Value::from(vec![Value::from("all"), existing, gate]),
        None => gate,
    };
    layer["filter"] = filter;
    true
}

/// Removes and returns `layer`'s gate, dropping its metadata once empty.
fn take_gate(layer: &mut Value) -> Option<Value> {
    let metadata = layer.get_mut("metadata")?.as_object_mut()?;
    let gate = metadata.remove(VISIBLE_KEY)?;
    if metadata.is_empty() {
        layer.as_object_mut()?.remove("metadata");
    }
    Some(gate)
}

/// Drops the sources no layer references. maplibre-native parses every declared
/// source when it loads a style.
fn prune_unused_sources(style: &mut Value) {
    let used: Vec<String> = style["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|layer| layer.get("source")?.as_str().map(str::to_owned))
        .collect();
    if let Some(sources) = style.get_mut("sources").and_then(Value::as_object_mut) {
        sources.retain(|name, _| used.contains(name));
    }
}

/// Evaluates an expression that depends only on `global-state`, for the gates
/// upstream writes: `literal`, `global-state`, `case`, `all`, `any`, `!`, the
/// comparisons, `in` and `length`. `None` for anything else (feature data, zoom,
/// other operators) or an option missing from `state`.
#[must_use]
pub fn evaluate(expr: &Value, state: &Map<String, Value>) -> Option<Value> {
    let Value::Array(items) = expr else {
        return Some(expr.clone());
    };
    let (op, args) = items.split_first()?;
    let eval = |arg: &Value| evaluate(arg, state);
    let truthy = |arg: &Value| eval(arg).and_then(|v| v.as_bool());
    match op.as_str()? {
        "literal" => args.first().cloned(),
        "global-state" => state.get(args.first()?.as_str()?).cloned(),
        "case" => evaluate_case(args, state),
        "all" => args
            .iter()
            .try_fold(true, |acc, arg| Some(acc && truthy(arg)?))
            .map(Value::Bool),
        "any" => args
            .iter()
            .try_fold(false, |acc, arg| Some(acc || truthy(arg)?))
            .map(Value::Bool),
        "!" => truthy(args.first()?).map(|b| Value::Bool(!b)),
        "==" => Some(Value::Bool(values_equal(
            &eval(args.first()?)?,
            &eval(args.get(1)?)?,
        ))),
        "!=" => Some(Value::Bool(!values_equal(
            &eval(args.first()?)?,
            &eval(args.get(1)?)?,
        ))),
        cmp @ ("<" | "<=" | ">" | ">=") => {
            compare(cmp, &eval(args.first()?)?, &eval(args.get(1)?)?)
        }
        "in" => contains(&eval(args.get(1)?)?, &eval(args.first()?)?).map(Value::Bool),
        "length" => length(&eval(args.first()?)?),
        _ => None,
    }
}

/// `["case", cond, out, ..., fallback]`: the output of the first true condition.
fn evaluate_case(args: &[Value], state: &Map<String, Value>) -> Option<Value> {
    let (fallback, branches) = args.split_last()?;
    for pair in branches.chunks(2) {
        let [condition, output] = pair else {
            return None;
        };
        if evaluate(condition, state)?.as_bool()? {
            return evaluate(output, state);
        }
    }
    evaluate(fallback, state)
}

/// Equality with numbers compared by value, so `2026` equals `2026.0`.
fn values_equal(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn compare(op: &str, a: &Value, b: &Value) -> Option<Value> {
    let ordering = match (a, b) {
        (Value::Number(_), Value::Number(_)) => a.as_f64()?.partial_cmp(&b.as_f64()?)?,
        (Value::String(x), Value::String(y)) => x.cmp(y),
        _ => return None,
    };
    let result = match op {
        "<" => ordering.is_lt(),
        "<=" => ordering.is_le(),
        ">" => ordering.is_gt(),
        _ => ordering.is_ge(),
    };
    Some(Value::Bool(result))
}

/// `["in", needle, haystack]` over an array or a string.
fn contains(haystack: &Value, needle: &Value) -> Option<bool> {
    match haystack {
        Value::Array(items) => Some(items.iter().any(|item| values_equal(item, needle))),
        Value::String(text) => Some(text.contains(needle.as_str()?)),
        _ => None,
    }
}

fn length(value: &Value) -> Option<Value> {
    match value {
        Value::Array(items) => Some(Value::from(items.len())),
        Value::String(text) => Some(Value::from(text.chars().count())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    fn layer_ids(style: &str) -> Vec<String> {
        let style: Value = serde_json::from_str(style).unwrap_or_default();
        style["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|layer| layer["id"].as_str().map(str::to_owned))
            .collect()
    }

    #[test]
    fn reads_each_declared_default() {
        let defaults =
            default_state(r#"{"state":{"tracks":{"default":"speed"},"date":{"default":1990}}}"#);
        let defaults = defaults.unwrap_or_default();
        assert_eq!(defaults.get("tracks"), Some(&json!("speed")));
        assert_eq!(defaults.get("date"), Some(&json!(1990)));
    }

    #[test]
    fn a_style_without_state_has_no_defaults() {
        assert!(default_state(r#"{"layers":[]}"#).is_ok_and(|defaults| defaults.is_empty()));
    }

    #[test]
    fn evaluates_upstream_track_gates() {
        // The shape upstream gives a per-view track layer.
        let gate = json!([
            "case",
            [
                "==",
                [
                    "in",
                    ["global-state", "tracks"],
                    ["literal", ["speed", "gauge"]]
                ],
                false
            ],
            false,
            ["<", ["global-state", "date"], 2026],
            false,
            true
        ]);
        let speed = state(json!({"tracks": "speed", "date": 2026}));
        let usage = state(json!({"tracks": "usage", "date": 2026}));
        let past = state(json!({"tracks": "speed", "date": 1990}));
        assert_eq!(evaluate(&gate, &speed), Some(json!(true)));
        assert_eq!(evaluate(&gate, &usage), Some(json!(false)));
        assert_eq!(evaluate(&gate, &past), Some(json!(false)));
    }

    #[test]
    fn evaluates_boolean_and_list_operators() {
        let options = state(json!({"signals": ["main", "speed"], "pois": false, "date": 2026.0}));
        let cases = [
            (json!(["all", ["global-state", "pois"], true]), json!(false)),
            (json!(["any", ["global-state", "pois"], true]), json!(true)),
            (json!(["!", ["global-state", "pois"]]), json!(true)),
            (
                json!([">", ["length", ["global-state", "signals"]], 0]),
                json!(true),
            ),
            (
                json!(["in", "main", ["global-state", "signals"]]),
                json!(true),
            ),
            (json!(["==", ["global-state", "date"], 2026]), json!(true)),
            (json!(["!=", ["global-state", "date"], 2026]), json!(false)),
        ];
        for (expr, expected) in cases {
            assert_eq!(evaluate(&expr, &options), Some(expected), "{expr}");
        }
    }

    #[test]
    fn feature_data_and_unknown_options_do_not_evaluate() {
        let options = state(json!({"tracks": "usage"}));
        assert_eq!(
            evaluate(&json!(["==", ["get", "state"], "present"]), &options),
            None
        );
        assert_eq!(
            evaluate(&json!(["global-state", "missing"]), &options),
            None
        );
        assert_eq!(evaluate(&json!(["<", ["zoom"], 8]), &options), None);
    }

    #[test]
    fn specialize_drops_hidden_layers_and_their_sources() {
        let style = json!({
            "sources": {"lines": {}, "signals": {}},
            "layers": [
                {"id": "usage", "source": "lines",
                 "metadata": {VISIBLE_KEY: ["==", ["global-state", "tracks"], "usage"]}},
                {"id": "speed", "source": "lines",
                 "metadata": {VISIBLE_KEY: ["==", ["global-state", "tracks"], "speed"]}},
                {"id": "signals", "source": "signals",
                 "metadata": {VISIBLE_KEY: [">", ["length", ["global-state", "signals"]], 0]}},
                {"id": "always", "source": "lines"},
            ],
        });
        let options = state(json!({"tracks": "usage", "signals": []}));
        let out = specialize(&style.to_string(), &options);
        assert_eq!(layer_ids(&out), ["usage", "always"]);
        let out: Value = serde_json::from_str(&out).unwrap_or_default();
        assert_eq!(out["sources"], json!({"lines": {}}));
        assert!(out["layers"][0].get("metadata").is_none());
    }

    #[test]
    fn specialize_keeps_other_metadata() {
        let style = json!({"layers": [{"id": "a", "metadata": {VISIBLE_KEY: true, "note": 1}}]});
        let out: Value =
            serde_json::from_str(&specialize(&style.to_string(), &Map::new())).unwrap_or_default();
        assert_eq!(out["layers"][0]["metadata"], json!({"note": 1}));
    }

    #[test]
    fn specialize_moves_an_unevaluable_gate_into_the_filter() {
        let gate = json!(["==", ["global-state", "missing"], true]);
        let style = json!({"layers": [{"id": "a", "filter": ["has", "ref"], "metadata": {VISIBLE_KEY: gate}}]});
        let out: Value =
            serde_json::from_str(&specialize(&style.to_string(), &Map::new())).unwrap_or_default();
        assert_eq!(
            out["layers"][0]["filter"],
            json!(["all", ["has", "ref"], gate])
        );
    }

    #[test]
    fn specialize_leaves_non_styles_alone() {
        assert_eq!(specialize("not json", &Map::new()), "not json");
        assert_eq!(
            specialize(r#"{"version":8}"#, &Map::new()),
            r#"{"version":8}"#
        );
    }
}
