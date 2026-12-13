//! A scripted look at a game screen: a short list of clicks, keys and hovers, a frame after each
//! (`ui_probe.py`).
//!
//! For mapping screens before a routine is written for them (the user, 2026-11-29: gear changes
//! while docked, tried first on a low-level weapon from the hold). Each step is one of
//!   {"click": [x, y]}  (optionally "button": "right"), {"double": [x, y]}, {"hover": [x, y]},
//!   {"key": "Escape"}, {"wait": seconds}, {"drag": [x, y, to_x, to_y]}
//! in the game client's own pixels, each optionally with a "label". The run keeps
//! frames/NN-<label>.png: the start, then one after every step. Nothing is read or decided; a
//! step is sent only through the guarded dispatcher (stop file, focus). Docked there is no hull,
//! so the hull gate is off, as for the ship change.
//!
//! Deviation: a label's `str.isalnum` is Rust's `char::is_alphanumeric` (they differ only on a
//! few non-Latin digit and letter classes).

use crate::exception::Exception;
use crate::pyjson::py_str;
use serde_json::{Map, Value, json};

pub const KINDS: [&str; 6] = ["click", "double", "hover", "key", "wait", "drag"];
pub const MAX_STEPS: usize = 40;

fn kinds_repr() -> String {
    format!("({})", KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", "))
}

fn pixels(value: &Value, count: usize) -> bool {
    value.as_array().is_some_and(|items| items.len() == count
        && items.iter().all(|v| (v.is_i64() || v.is_u64()) && v.as_i64().is_some_and(|v| v >= 0)))
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

/// The steps as given, or ValueError naming the first bad one.
pub fn parse_steps(steps: &Value) -> Result<Vec<Map<String, Value>>, Exception> {
    let Some(steps) = steps.as_array().filter(|s| !s.is_empty() && s.len() <= MAX_STEPS) else {
        return Err(Exception::value("steps"));
    };
    let mut parsed = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let kinds: Vec<&str> = KINDS.iter().copied().filter(|kind| step.as_object().is_some_and(|s| s.contains_key(*kind))).collect();
        if kinds.len() != 1 {
            return Err(Exception::value(format!("step {index}: one of {}", kinds_repr())));
        }
        let (kind, value) = (kinds[0], &step[kinds[0]]);
        match kind {
            "click" | "double" | "hover" => if !pixels(value, 2) {
                return Err(Exception::value(format!("step {index}: {kind} needs [x, y]")));
            },
            "drag" => if !pixels(value, 4) {
                return Err(Exception::value(format!("step {index}: drag needs [x, y, to_x, to_y]")));
            },
            "key" => if !value.as_str().is_some_and(|k| !k.is_empty()) {
                return Err(Exception::value(format!("step {index}: key")));
            },
            _ => if !value.as_f64().is_some_and(|v| (0.0..=30.0).contains(&v)) {
                return Err(Exception::value(format!("step {index}: wait 0-30 s")));
            },
        }
        let button = step.get("button").cloned().unwrap_or(json!("left"));
        if button != json!("left") && button != json!("right") {
            return Err(Exception::value(format!("step {index}: button")));
        }
        let label = if truthy(step.get("label")) { py_str(&step["label"]) } else { kind.to_string() };
        let label: String = label.chars().take(40)
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
        let mut row = Map::new();
        row.insert("kind".into(), json!(kind));
        row.insert("value".into(), value.clone());
        row.insert("button".into(), button);
        row.insert("label".into(), json!(label));
        parsed.push(row);
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_checked_and_labels_made_file_safe() {
        let steps = json!([{"click": [10, 20], "button": "right", "label": "open shop!"}, {"wait": 1.5},
                           {"key": "Escape"}, {"drag": [1, 2, 3, 4]}]);
        let parsed = parse_steps(&steps).unwrap();
        assert_eq!(Value::Object(parsed[0].clone()), json!({"kind": "click", "value": [10, 20], "button": "right", "label": "open-shop-"}));
        assert_eq!(parsed[1]["label"], json!("wait"));
        for (bad, message) in [(json!([]), "steps"), (json!({"click": [1, 2]}), "steps"),
                               (json!([{"click": [1, 2], "key": "A"}]), "step 0: one of ('click', 'double', 'hover', 'key', 'wait', 'drag')"),
                               (json!([{"hover": [1, -2]}]), "step 0: hover needs [x, y]"),
                               (json!([{"drag": [1, 2, 3]}]), "step 0: drag needs [x, y, to_x, to_y]"),
                               (json!([{"key": ""}]), "step 0: key"), (json!([{"wait": 31}]), "step 0: wait 0-30 s"),
                               (json!([{"wait": true}]), "step 0: wait 0-30 s"),
                               (json!([{"click": [1, 2]}, {"click": [1, 2], "button": "middle"}]), "step 1: button")] {
            assert_eq!(parse_steps(&bad).unwrap_err().message, message);
        }
        assert!(parse_steps(&Value::Array(vec![json!({"wait": 0}); 41])).is_err());
        assert_eq!(parse_steps(&json!([{"key": "A", "label": "z\u{f3}\u{142}w ".repeat(20)}])).unwrap()[0]["label"].as_str().unwrap().chars().count(), 40);
    }
}
