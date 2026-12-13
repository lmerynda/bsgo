//! Small in-memory execution mailbox; updates perform no I/O or control work (`execution_status.py`).

use crate::clock;
use crate::pyjson::float;
use serde_json::{Map, Value, json};
use std::sync::Mutex;

/// `datetime.now(timezone.utc).isoformat()`: microseconds, left out when zero, and "+00:00".
pub fn utc_iso() -> String {
    let now = chrono::Utc::now();
    if now.timestamp_subsec_micros() == 0 {
        now.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        now.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
    }
}

/// One `update(...)`: Python's keyword arguments. `processing`, `waiting_for`,
/// `expected_next_step`, `reason` and `terminal` replace the current values every time (None
/// clears them); the rest change only when given.
#[derive(Debug, Clone, Default)]
pub struct Update {
    pub phase: Option<String>,
    pub processing: Option<String>,
    pub waiting_for: Option<String>,
    pub expected_next_step: Option<String>,
    pub reason: Option<String>,
    pub blocker: Option<String>,
    pub progress: Option<String>,
    pub confirmed_effect: Option<Value>,
    pub terminal: bool,
    pub warnings: Option<Vec<String>>,
    pub visible_scan: Option<Value>,
    pub loop_step: Option<Value>,
}

pub struct ExecutionStatus {
    value: Mutex<Map<String, Value>>,
}

impl Default for ExecutionStatus {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutionStatus {
    pub fn new() -> Self {
        let (now, utc) = (float(clock::monotonic()), utc_iso());
        let value = json!({"schema_version": 1, "phase": "initializing",
            "processing": "initializing diagnostic components", "waiting_for": null,
            "expected_next_step": null, "phase_entered_monotonic": now,
            "phase_entered_utc": utc, "updated_monotonic": now, "updated_utc": utc,
            "reason": null, "first_blocker": null, "last_progress": null,
            "last_input_intent": null, "last_input_delivery": null,
            "last_confirmed_effect": null, "terminal": false, "warnings": [], "loop": null});
        ExecutionStatus { value: Mutex::new(value.as_object().unwrap().clone()) }
    }

    pub fn update(&self, update: Update) {
        let (now, utc) = (float(clock::monotonic()), utc_iso());
        let mut value = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if value["terminal"] == Value::Bool(true) {
            return;
        }
        if let Some(phase) = update.phase
            && value["phase"].as_str() != Some(phase.as_str()) {
            value.insert("phase".into(), json!(phase));
            value.insert("phase_entered_monotonic".into(), now.clone());
            value.insert("phase_entered_utc".into(), json!(utc));
        }
        value.insert("processing".into(), json!(update.processing));
        value.insert("waiting_for".into(), json!(update.waiting_for));
        value.insert("expected_next_step".into(), json!(update.expected_next_step));
        value.insert("reason".into(), json!(update.reason));
        value.insert("updated_monotonic".into(), now.clone());
        value.insert("updated_utc".into(), json!(utc));
        value.insert("terminal".into(), json!(update.terminal));
        if let Some(blocker) = update.blocker.filter(|b| !b.is_empty())
            && value["first_blocker"].is_null() {
            value.insert("first_blocker".into(), json!(blocker));
        }
        if let Some(progress) = update.progress {
            value.insert("last_progress".into(), json!({"message": progress, "at_monotonic": now, "at_utc": utc}));
        }
        if let Some(effect) = update.confirmed_effect {
            value.insert("last_confirmed_effect".into(), effect);
        }
        if let Some(warnings) = update.warnings {
            value.insert("warnings".into(), json!(warnings));
        }
        if let Some(scan) = update.visible_scan {
            value.insert("visible_scan".into(), scan);
        }
        // A repeating routine's current step; persists until replaced.
        if let Some(step) = update.loop_step {
            value.insert("loop".into(), step);
        }
    }

    /// The status with the latest input intent and delivery sampled independently: neither
    /// becomes an image-confirmed game effect.
    pub fn read(&self, intent: Option<Value>, delivery: Option<Value>) -> Value {
        let mut result = self.value.lock().unwrap_or_else(|e| e.into_inner()).clone();
        result.insert("last_input_intent".into(), intent.unwrap_or(Value::Null));
        result.insert("last_input_delivery".into(), delivery.unwrap_or(Value::Null));
        Value::Object(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_progress_blockers_and_the_terminal_freeze() {
        let status = ExecutionStatus::new();
        let start = status.read(None, None);
        assert_eq!(start["phase"], "initializing");
        let keys: Vec<&String> = start.as_object().unwrap().keys().collect();
        assert_eq!(keys.first().map(|k| k.as_str()), Some("schema_version"));
        status.update(Update { phase: Some("running".into()), processing: Some("scan".into()), blocker: Some("first".into()),
                               progress: Some("one".into()), ..Default::default() });
        status.update(Update { phase: Some("running".into()), blocker: Some("second".into()),
                               visible_scan: Some(json!({"rows": []})), ..Default::default() });
        let read = status.read(Some(json!({"kind": "key_down"})), None);
        assert_eq!(read["first_blocker"], "first");
        assert_eq!(read["processing"], Value::Null, "processing is replaced on every update");
        assert_eq!(read["phase_entered_monotonic"], status.read(None, None)["phase_entered_monotonic"]);
        assert_eq!(read["last_progress"]["message"], "one");
        assert_eq!(read["last_input_intent"]["kind"], "key_down");
        assert_eq!(read.as_object().unwrap().keys().last().map(|k| k.as_str()), Some("visible_scan"));
        status.update(Update { phase: Some("blocked".into()), terminal: true, ..Default::default() });
        status.update(Update { phase: Some("running".into()), ..Default::default() });
        assert_eq!(status.read(None, None)["phase"], "blocked");
        assert!(utc_iso().ends_with("+00:00"));
    }
}
