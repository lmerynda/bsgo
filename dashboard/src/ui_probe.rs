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
//! few non-Latin digit and letter classes). run_ui_probe takes an optional sleep (Python used
//! time.sleep).

use crate::exception::Exception;
use crate::program::{Core, Program, RunOptions, run_program};
use crate::pyjson::py_str;
use crate::ship::Ship;
use crate::ship_change::{Sleep, real_sleep};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

pub struct UiProbe {
    core: Core,
    pub steps: Vec<Map<String, Value>>,
    pub settle: f64,
    pub folder: Option<PathBuf>,
    pub shots: usize,
    pub sleep: Sleep,
}

impl UiProbe {
    pub fn new(steps: &Value, settle: f64) -> Result<Self, Exception> {
        let steps = parse_steps(steps)?;
        let core = Core::new("ui_probe");
        core.update(vec![("frames", json!([]))]);
        Ok(UiProbe { core, steps, settle, folder: None, shots: 0, sleep: real_sleep() })
    }

    fn keep(&mut self, ship: &Ship, label: &str) -> Result<(), Exception> {
        let image = ship.capture(30.0)?;
        let Some(folder) = &self.folder else { return Ok(()) };
        let name = format!("{:02}-{label}.png", self.shots);
        image.save(folder.join(&name)).map_err(|e| Exception::new("OSError", e.to_string()))?;
        self.shots += 1;
        if let Some(frames) = self.core.result().get_mut("frames").and_then(Value::as_array_mut) {
            frames.push(json!(name));
        }
        Ok(())
    }

    fn state_run(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        self.keep(ship, "start")?;
        let at = |value: &Value, index: usize| value[index].as_i64().unwrap_or_default();
        for (index, step) in self.steps.clone().iter().enumerate() {
            let (kind, value) = (step["kind"].as_str().unwrap_or_default(), &step["value"]);
            match kind {
                "click" => {
                    ship.click(at(value, 0), at(value, 1), "probe_click", step["button"].as_str().unwrap_or("left"))?;
                }
                "double" => {
                    ship.click(at(value, 0), at(value, 1), "probe_double", "left")?;
                    (self.sleep)(0.12);
                    ship.click(at(value, 0), at(value, 1), "probe_double", "left")?;
                }
                "drag" => {
                    ship.drag(at(value, 0), at(value, 1), at(value, 2), at(value, 3), "probe_drag", "left")?;
                }
                "hover" => {
                    ship.hover(at(value, 0), at(value, 1), "probe_hover")?;
                }
                "key" => {
                    ship.press(value.as_str().unwrap_or_default(), Some("probe_key"))?;
                }
                _ => (self.sleep)(value.as_f64().unwrap_or_default()),
            }
            self.decide("step", vec![("index", json!(index)), ("action", json!(kind)), ("value", value.clone())]);
            (self.sleep)(self.settle);
            self.keep(ship, step["label"].as_str().unwrap_or_default())?;
        }
        self.core.update(vec![("state", json!("recorded")), ("reason", json!("probed"))]);
        Ok(None)
    }
}

impl Program for UiProbe {
    fn core(&self) -> &Core {
        &self.core
    }

    fn initial(&self) -> &'static str {
        "run"
    }

    /// Docked: no flight HUD.
    fn hud_watch(&self) -> bool {
        false
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        match name {
            "run" => self.state_run(ship),
            other => Err(Exception::new("AttributeError", format!("'UiProbe' object has no attribute 'state_{other}'"))),
        }
    }
}

/// Docked there is no hull: inputs are gated by the stop file and focus only.
pub fn run_ui_probe(output: &Path, steps: &Value, sleep: Option<Sleep>, mut options: RunOptions) -> Result<Map<String, Value>, Exception> {
    let mut program = UiProbe::new(steps, 1.2)?;
    if let Some(sleep) = sleep {
        program.sleep = sleep;
    }
    let folder = output.join("frames");
    std::fs::create_dir_all(&folder).map_err(|e| Exception::new("OSError", e.to_string()))?;
    program.folder = Some(folder);
    options.guard = Some(Arc::new(|_record| true));
    run_program(&mut program, output, options)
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
