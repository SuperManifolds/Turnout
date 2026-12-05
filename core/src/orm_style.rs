//! The ORM style's `global-state` options: their defaults, and the option gates
//! on its layers.
//!
//! The `OpenRailwayMap` style is one style driven by a `state` block: a track mode
//! plus per-option toggles (stations, signals, POIs, platforms, lifecycle filters,
//! ...). Upstream gates most layers on those options through `layout.visibility`.
//! The style build moves each gate into the layer's metadata under
//! [`VISIBLE_KEY`]. [`gates_to_visibility`] turns the gates back into visibility
//! expressions when a renderer loads the style, so one renderer serves every set
//! of option values by switching its `global-state`; maplibre-native skips a
//! hidden layer entirely. [`specialize`] instead drops the layers one set of values
//! hides, which `orm-bench visibility` uses as its reference. A gate left in a
//! layer's filter would be evaluated for every feature, which is most of a tile's
//! render time.

use serde::Deserialize;
use serde_json::{Map, Value};

/// Layer metadata key holding the layer's option gate, an expression over
/// `global-state` that is true when the layer draws. Written by
/// `scripts/build_orm_style.py` (`VISIBLE_METADATA_KEY`).
pub const VISIBLE_KEY: &str = "turnout:visible";

/// The `layout.visibility` values.
const VISIBLE: &str = "visible";
const HIDDEN: &str = "none";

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
    gate_into_filter(layer, gate);
    true
}

/// `style_json` with each layer's gate as its `layout.visibility`,
/// `["case", gate, "visible", "none"]`, so one loaded style serves every set of
/// option values: maplibre-native re-evaluates the visibility when a renderer's
/// `global-state` changes, and a hidden layer costs nothing to render. A gate
/// that reads more than `global-state` moves into the layer's filter, and a layer
/// already hidden by a literal `none` stays hidden. Input that isn't a style comes
/// back unchanged.
#[must_use]
pub fn gates_to_visibility(style_json: &str) -> String {
    let Ok(mut style) = serde_json::from_str::<Value>(style_json) else {
        return style_json.to_owned();
    };
    let Some(layers) = style.get_mut("layers").and_then(Value::as_array_mut) else {
        return style_json.to_owned();
    };
    for layer in layers {
        gate_into_visibility(layer);
    }
    style.to_string()
}

/// Moves `layer`'s gate into its `layout.visibility`, or into its filter when the
/// gate isn't a visibility expression maplibre-native accepts.
fn gate_into_visibility(layer: &mut Value) {
    let Some(gate) = take_gate(layer) else {
        return;
    };
    if !reads_only_state(&gate) {
        gate_into_filter(layer, gate);
        return;
    }
    let Some(fields) = layer.as_object_mut() else {
        return;
    };
    let layout = fields
        .entry("layout")
        .or_insert_with(|| Value::Object(Map::new()));
    if layout.get("visibility").and_then(Value::as_str) == Some(HIDDEN) {
        return;
    }
    layout["visibility"] = Value::from(vec![
        Value::from("case"),
        gate,
        Value::from(VISIBLE),
        Value::from(HIDDEN),
    ]);
}

/// ANDs `gate` into `layer`'s filter, where the renderer evaluates it per feature.
fn gate_into_filter(layer: &mut Value, gate: Value) {
    let filter = match layer.get_mut("filter").map(Value::take) {
        Some(existing) => Value::from(vec![Value::from("all"), existing, gate]),
        None => gate,
    };
    layer["filter"] = filter;
}

/// Whether `expr` uses only [`STATE_OPERATORS`], so it depends on nothing but
/// `global-state`: the only input maplibre-native allows a visibility expression.
fn reads_only_state(expr: &Value) -> bool {
    let Value::Array(items) = expr else {
        return !expr.is_object();
    };
    let Some((Value::String(op), args)) = items.split_first() else {
        return false;
    };
    op == "literal" || (STATE_OPERATORS.contains(&op.as_str()) && args.iter().all(reads_only_state))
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

/// The expression operators [`evaluate`] reads, all of them over `global-state`
/// or constants.
const STATE_OPERATORS: [&str; 14] = [
    "literal",
    "global-state",
    "case",
    "all",
    "any",
    "!",
    "==",
    "!=",
    "<",
    "<=",
    ">",
    ">=",
    "in",
    "length",
];

/// Evaluates an expression that depends only on `global-state`, for the gates
/// upstream writes: the [`STATE_OPERATORS`]. `None` for anything else (feature
/// data, zoom, other operators) or an option missing from `state`.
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
    fn gates_become_visibility_expressions() {
        let gate = json!(["==", ["global-state", "tracks"], "usage"]);
        let style = json!({"layers": [
            {"id": "usage", "layout": {"visibility": "visible"}, "metadata": {VISIBLE_KEY: gate, "note": 1}},
            {"id": "plain"},
        ]});
        let out: Value =
            serde_json::from_str(&gates_to_visibility(&style.to_string())).unwrap_or_default();
        assert_eq!(
            out["layers"][0]["layout"]["visibility"],
            json!(["case", gate, "visible", "none"])
        );
        assert_eq!(out["layers"][0]["metadata"], json!({"note": 1}));
        assert_eq!(out["layers"][1], json!({"id": "plain"}));
    }

    #[test]
    fn a_gate_reading_feature_data_moves_into_the_filter() {
        let gate = json!(["all", ["global-state", "pois"], ["has", "ref"]]);
        let style = json!({"layers": [{"id": "a", "filter": ["has", "name"], "metadata": {VISIBLE_KEY: gate}}]});
        let out: Value =
            serde_json::from_str(&gates_to_visibility(&style.to_string())).unwrap_or_default();
        assert_eq!(out["layers"][0]["filter"], json!(["all", ["has", "name"], gate]));
        assert!(out["layers"][0].get("layout").is_none());
    }

    #[test]
    fn a_hidden_layer_stays_hidden() {
        let style = json!({"layers": [{"id": "a", "layout": {"visibility": "none"},
            "metadata": {VISIBLE_KEY: ["global-state", "pois"]}}]});
        let out: Value =
            serde_json::from_str(&gates_to_visibility(&style.to_string())).unwrap_or_default();
        assert_eq!(out["layers"][0]["layout"]["visibility"], json!("none"));
    }

    #[test]
    fn literal_arrays_read_no_state() {
        assert!(reads_only_state(&json!(["in", ["global-state", "tracks"], ["literal", ["speed", "get"]]])));
        assert!(!reads_only_state(&json!(["<", ["zoom"], 8])));
        assert!(!reads_only_state(&json!(["speed", "gauge"])));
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
