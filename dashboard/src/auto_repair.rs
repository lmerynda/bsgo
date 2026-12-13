//! Auto-repair: one hull-repair rule for every farm, behind one on/off setting (`auto_repair.py`).
//!
//! With the hull `at` or more below full, the hull repair is clicked: the ability with a
//! use count, third in the row under the weapon slots. At most once per `wait` seconds; a
//! hull that has not risen 3 s later is noted as `repair_no_effect`. The setting
//! (`auto-repair.json` beside the runs) is read on every check.
//!
//! Hull and maximum are JSON values so the journalled detail keeps Python's int/float.

use crate::pyjson;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SETTING_FILE: &str = "auto-repair.json";
/// Native HUD px from the client's bottom-right corner to the repair icon.
pub const REPAIR_OFFSET: (f64, f64) = (333.0, 111.0);

/// An on/off switch stored as `{"enabled": bool}` (default on); shared by the panel, the CLI
/// and the farms.
pub struct RepairSetting {
    pub path: PathBuf,
    lock: Mutex<()>,
}

impl RepairSetting {
    pub fn new(path: impl AsRef<Path>) -> Self {
        RepairSetting { path: path.as_ref().to_path_buf(), lock: Mutex::new(()) }
    }

    pub fn get(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return true };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(saved)) => saved.get("enabled") != Some(&Value::Bool(false)),
            _ => true,
        }
    }

    /// Store `enabled` (a JSON bool); false when it is anything else.
    pub fn set(&self, enabled: &Value) -> bool {
        let Value::Bool(enabled) = enabled else { return false };
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = pyjson::dumps(&json!({"enabled": enabled}), pyjson::DEFAULT).unwrap();
        std::fs::write(&self.path, text).is_ok()
    }
}

/// `type(v) in (int, float)`.
pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

pub struct AutoRepair {
    pub enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub at: f64,
    pub wait: f64,
    /// (time, hull at the click); the hull is None once judged.
    pub last: Option<(f64, Option<Value>)>,
    pub count: u64,
}

impl Default for AutoRepair {
    fn default() -> Self {
        AutoRepair { enabled: Box::new(|| true), at: 1000.0, wait: 60.0, last: None, count: 0 }
    }
}

impl AutoRepair {
    pub fn new(enabled: Box<dyn Fn() -> bool + Send + Sync>, at: f64, wait: f64) -> Self {
        AutoRepair { enabled, at, wait, last: None, count: 0 }
    }

    /// Click the repair when due. `size()` is the client size, `click(x, y)` delivers it and
    /// `decide(kind, detail)` journals.
    #[allow(clippy::too_many_arguments)]
    pub fn check(&mut self, hull: &Value, maximum: &Value, scale: Option<f64>, now: f64,
                 size: &mut dyn FnMut() -> (u32, u32), click: &mut dyn FnMut(i64, i64),
                 decide: &mut dyn FnMut(&str, Map<String, Value>)) -> bool {
        if let Some((at, Some(before))) = self.last.clone()
            && now - at >= 3.0 {
            // It heals at once, if slowly: a hull that did not rise means the click did nothing.
            if let (Some(h), Some(b)) = (number(hull), number(&before))
                && h <= b {
                decide("repair_no_effect", detail(&[("hull", hull.clone())]));
            }
            self.last = Some((at, None));
        }
        let (Some(h), Some(m)) = (number(hull), number(maximum)) else { return false };
        if m - h < self.at {
            return false;
        }
        let scale = scale.filter(|s| *s != 0.0);
        if self.last.as_ref().is_some_and(|(at, _)| now - at < self.wait) || scale.is_none() || !(self.enabled)() {
            return false;
        }
        let scale = scale.unwrap();
        let (width, height) = size();
        click(pyjson::round_int(width as f64 - REPAIR_OFFSET.0 * scale), pyjson::round_int(height as f64 - REPAIR_OFFSET.1 * scale));
        self.last = Some((now, Some(hull.clone())));
        self.count += 1;
        decide("repair_used", detail(&[("hull", hull.clone()), ("maximum", maximum.clone())]));
        true
    }
}

pub(crate) fn detail(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(repair: &mut AutoRepair, hull: Value, now: f64, clicks: &mut Vec<(i64, i64)>, decisions: &mut Vec<String>) -> bool {
        repair.check(&hull, &json!(10000), Some(0.8655), now, &mut || (2560, 1440),
                     &mut |x, y| clicks.push((x, y)), &mut |kind, _| decisions.push(kind.into()))
    }

    #[test]
    fn repairs_once_per_wait_and_notes_a_click_that_did_nothing() {
        let (mut clicks, mut decisions) = (Vec::new(), Vec::new());
        let mut repair = AutoRepair::default();
        assert!(!run(&mut repair, json!(9001), 0.0, &mut clicks, &mut decisions), "999 below full");
        assert!(run(&mut repair, json!(9000), 0.0, &mut clicks, &mut decisions));
        // 2560 - 333 * .8655 = 2271.79; 1440 - 111 * .8655 = 1343.93
        assert_eq!(clicks, [(2272, 1344)]);
        assert!(!run(&mut repair, json!(8000.5), 10.0, &mut clicks, &mut decisions), "within the wait");
        assert_eq!(decisions, ["repair_used", "repair_no_effect"]);
        assert!(run(&mut repair, json!(8000), 60.0, &mut clicks, &mut decisions));
        assert!(!run(&mut repair, json!(8500), 63.0, &mut clicks, &mut decisions));
        assert_eq!(decisions, ["repair_used", "repair_no_effect", "repair_used"], "the hull rose: no note");
        assert!(!run(&mut repair, json!(null), 200.0, &mut clicks, &mut decisions));
        assert_eq!(repair.count, 2);
    }

    #[test]
    fn a_switched_off_setting_or_no_scale_clicks_nothing() {
        let mut repair = AutoRepair::new(Box::new(|| false), 1000.0, 60.0);
        let mut n = 0;
        assert!(!repair.check(&json!(1), &json!(5000), Some(1.0), 0.0, &mut || (100, 100), &mut |_, _| n += 1, &mut |_, _| {}));
        let mut repair = AutoRepair::default();
        assert!(!repair.check(&json!(1), &json!(5000), Some(0.0), 0.0, &mut || (100, 100), &mut |_, _| n += 1, &mut |_, _| {}));
        assert!(!repair.check(&json!(1), &json!(true), Some(1.0), 0.0, &mut || (100, 100), &mut |_, _| n += 1, &mut |_, _| {}));
        assert_eq!(n, 0);
    }

    #[test]
    fn the_setting_defaults_on_and_stores_only_bools() {
        let dir = std::env::temp_dir().join(format!("bsgo-repair-{}", std::process::id()));
        let setting = RepairSetting::new(dir.join("nested").join(SETTING_FILE));
        assert!(setting.get());
        assert!(!setting.set(&json!(0)));
        assert!(setting.set(&json!(false)));
        assert_eq!(std::fs::read_to_string(&setting.path).unwrap(), r#"{"enabled": false}"#);
        assert!(!setting.get());
        std::fs::write(&setting.path, "{not json").unwrap();
        assert!(setting.get());
        std::fs::write(&setting.path, r#"[false]"#).unwrap();
        assert!(setting.get());
        let _ = std::fs::remove_dir_all(dir);
    }
}
