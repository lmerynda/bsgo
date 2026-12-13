//! Gameplay evidence, separate from lossy diagnostic logging (`events.py`).

use crate::state::{ObservationContext, Snapshot};
use serde_json::{Map, Value, json};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct EventEvidence {
    pub kind: String,
    pub observed_at: f64,
    pub payload: Map<String, Value>,
}

impl EventEvidence {
    pub fn new(kind: &str, observed_at: f64, payload: Value) -> Self {
        assert!(observed_at.is_finite(), "event observed_at must be a finite monotonic-clock timestamp");
        let payload = match payload {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => panic!("event payload must be a mapping, got {other}"),
        };
        EventEvidence { kind: kind.into(), observed_at, payload }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ObservedEvent {
    pub sequence: u64,
    pub context: ObservationContext,
    pub acquisition_sequence: u64,
    pub observed_at: f64,
    pub kind: String,
    pub payload: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventBatch {
    pub events: Vec<ObservedEvent>,
    pub next_cursor: u64,
    pub oldest_sequence: u64,
    pub gap: bool,
}

#[derive(Debug, Clone)]
pub struct ObservationView {
    pub snapshot: Option<Arc<Snapshot>>,
    pub events: EventBatch,
}

/// Reject stale/invalid fields; a publication timestamp is not new evidence.
/// Errors carry Python's messages: `observation_unavailable`, `field_unavailable:<name>`.
pub fn current_field<'a>(snapshot: Option<&'a Snapshot>, name: &str, now: f64, max_age: f64) -> Result<&'a Value, String> {
    if !now.is_finite() {
        return Err("now must be a finite monotonic-clock timestamp".into());
    }
    let snapshot = match snapshot {
        Some(s) if s.healthy && s.acquired_at <= s.published_at && s.published_at <= now
            && 0.0 <= now - s.acquired_at && now - s.acquired_at <= max_age => s,
        _ => return Err("observation_unavailable".into()),
    };
    match snapshot.fields.get(name) {
        Some(field) if field.valid && !field.value.is_null() && field.observed_at <= snapshot.acquired_at
            && 0.0 <= now - field.observed_at && now - field.observed_at <= max_age => Ok(&field.value),
        _ => Err(format!("field_unavailable:{name}")),
    }
}

/// One producer derives transitions; invalid evidence breaks continuity.
#[derive(Debug, Default)]
pub struct EventDetector {
    context: Option<ObservationContext>,
    scan_marker: Option<(Value, Value)>,
    selected: Option<Value>,
    selection_revision: Option<Value>,
    inventory: Option<Map<String, Value>>,
    inventory_conflict: Option<Value>,
}

fn is_int(value: &Value) -> bool {
    value.as_i64().is_some() || value.as_u64().is_some()
}

impl EventDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, snapshot: &Snapshot) -> Vec<EventEvidence> {
        let context = snapshot.context();
        if self.context.as_ref() != Some(&context) {
            *self = Self::default();
            self.context = Some(context);
        }
        let value = |name: &str| current_field(Some(snapshot), name, snapshot.published_at, 2.0).ok().cloned();
        let mut events = Vec::new();
        let conflict = value("inventory_conflict");
        if conflict == Some(Value::Bool(true)) && self.inventory_conflict != Some(Value::Bool(true)) {
            events.push(EventEvidence::new("inventory_conflict", snapshot.acquired_at, json!({})));
        }
        self.inventory_conflict = conflict;
        let selected = value("asteroid_selected");
        let revision = value("selection_revision");
        if self.selected == Some(Value::Bool(true)) && selected == Some(Value::Bool(false)) {
            events.push(EventEvidence::new("selected_target_disappeared", snapshot.acquired_at,
                json!({"selection_revision": self.selection_revision.clone()})));
        }
        if let (Some(r), Some(old)) = (&revision, &self.selection_revision)
            && r != old {
            events.push(EventEvidence::new("selection_changed", snapshot.acquired_at, json!({"selection_revision": r})));
        }
        if let Some(Value::Object(scan)) = value("scan_result")
            && scan.get("scan_id").is_some_and(|id| !id.is_null()) {
            let marker = (revision.clone().unwrap_or(Value::Null), scan["scan_id"].clone());
            if self.scan_marker.as_ref() != Some(&marker) {
                let resource_ok = matches!(scan.get("resource").and_then(Value::as_str), Some("Water" | "Tylium" | "empty"));
                if resource_ok && scan.get("eligible").is_some_and(Value::is_boolean) {
                    let mut payload = scan.clone();
                    payload.insert("selection_revision".into(), revision.clone().unwrap_or(Value::Null));
                    events.push(EventEvidence::new("scan_result", snapshot.fields["scan_result"].observed_at, Value::Object(payload)));
                    self.scan_marker = Some(marker);
                }
            }
        }
        match value("inventory") {
            Some(Value::Object(inventory)) if !inventory.is_empty()
                && inventory.iter().all(|(k, v)| (k == "Water" || k == "Tylium") && is_int(v) && v.as_i64().is_some_and(|n| n >= 0)) => {
                if let Some(previous_inventory) = &self.inventory {
                    for (resource, amount) in &inventory {
                        if let Some(previous) = previous_inventory.get(resource)
                            && amount != previous {
                            let (a, p) = (amount.as_i64().unwrap(), previous.as_i64().unwrap());
                            events.push(EventEvidence::new("resource_change", snapshot.fields["inventory"].observed_at,
                                json!({"resource": resource, "before": p, "after": a, "delta": a - p,
                                       "selection_revision": revision.clone()})));
                        }
                    }
                }
                self.inventory = Some(inventory);
            }
            _ => self.inventory = None,
        }
        self.selected = selected;
        self.selection_revision = revision;
        events
    }
}
