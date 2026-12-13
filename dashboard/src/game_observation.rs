//! Shared game observation feed for indicators, planners, and optional features
//! (`game_observation.py`).
//!
//! Reading this feed never queries an action controller or creates an assessment. The
//! immutable SnapshotStore is the in-process decision input; HTTP is a view.
//!
//! The projections read JSON-shaped provider data, so they keep Python's dict
//! semantics through the `py` helpers: `.get` on anything, truthiness, `is True`,
//! numeric equality across int/float/bool, and int-vs-float results. A nonfinite
//! number cannot be held in a `serde_json::Value`; Rust producers write null instead.

use crate::live_frame::LiveFrameStore;
use crate::state::{Snapshot, SnapshotStore};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_IMAGE_AGE_SECONDS: f64 = 2.0;
pub const SHIP_UNITS: [(&str, &str); 5] = [("speed", "m/s"), ("hull_current", "hp"), ("hull_max", "hp"),
                                           ("energy_current", "energy"), ("energy_max", "energy")];

/// Python value semantics over JSON values.
pub mod py {
    use serde_json::{Map, Value};

    pub static NULL: Value = Value::Null;

    /// A Python int or float.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Num {
        Int(i64),
        Float(f64),
    }

    impl Num {
        pub fn f(self) -> f64 {
            match self {
                Num::Int(i) => i as f64,
                Num::Float(f) => f,
            }
        }

        pub fn sub(self, other: Num) -> Num {
            match (self, other) {
                (Num::Int(a), Num::Int(b)) => Num::Int(a - b),
                (a, b) => Num::Float(a.f() - b.f()),
            }
        }

        pub fn add(self, other: Num) -> Num {
            match (self, other) {
                (Num::Int(a), Num::Int(b)) => Num::Int(a + b),
                (a, b) => Num::Float(a.f() + b.f()),
            }
        }

        /// `max(0, self)`: the int 0 unless self is greater.
        pub fn max0(self) -> Num {
            if self.f() > 0. { self } else { Num::Int(0) }
        }

        pub fn to_value(self) -> Value {
            match self {
                Num::Int(i) => Value::from(i),
                Num::Float(f) => crate::pyjson::float(f),
            }
        }
    }

    /// `x if type(x) in (int, float) and math.isfinite(x) else None`.
    pub fn number(value: &Value) -> Option<Num> {
        let Value::Number(n) = value else { return None };
        if let Some(i) = n.as_i64() {
            Some(Num::Int(i))
        } else if let Some(u) = n.as_u64() {
            Some(Num::Float(u as f64))
        } else {
            n.as_f64().filter(|f| f.is_finite()).map(Num::Float)
        }
    }

    /// `value.get(key)` that is None for a missing key or a non-dict value.
    pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
        value.get(key).unwrap_or(&NULL)
    }

    /// `value.get(key, default)`: the default only when the key is missing.
    pub fn get_or(value: &Value, key: &str, default: Value) -> Value {
        match value.as_object().and_then(|m| m.get(key)) {
            Some(found) => found.clone(),
            None => default,
        }
    }

    pub fn is_true(value: &Value) -> bool {
        *value == Value::Bool(true)
    }

    pub fn is_dict(value: &Value) -> bool {
        value.is_object()
    }

    pub fn truthy(value: &Value) -> bool {
        match value {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }

    /// `a or b`.
    pub fn or(a: &Value, b: Value) -> Value {
        if truthy(a) { a.clone() } else { b }
    }

    /// `x or {}` for dict-shaped values.
    pub fn or_empty(value: &Value) -> Value {
        or(value, Value::Object(Map::new()))
    }

    fn numeric(value: &Value) -> Option<f64> {
        match value {
            Value::Bool(b) => Some(if *b { 1. } else { 0. }),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }

    /// Python `==`: numbers (and bools) compare by value across int and float.
    pub fn eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| eq(p, q)),
            (Value::Object(x), Value::Object(y)) => x.len() == y.len()
                && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| eq(v, w))),
            _ => match (numeric(a), numeric(b)) {
                (Some(x), Some(y)) => x == y,
                (None, None) => a == b,
                _ => false,
            },
        }
    }

    /// `list(dict.fromkeys(items))`.
    pub fn unique(items: Vec<Value>) -> Vec<Value> {
        let mut seen: Vec<Value> = Vec::new();
        for item in items {
            if !seen.iter().any(|s| eq(s, &item)) {
                seen.push(item);
            }
        }
        seen
    }

    pub fn object(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }
}

use py::{Num, get, is_true, number, truthy};

fn in_window(age: f64) -> bool {
    (0. ..MAX_IMAGE_AGE_SECONDS).contains(&age)
}

/// Reject one instrument without discarding unrelated ship instruments.
fn ship_reading_reason(name: &str, telemetry: &Value) -> Value {
    let reasons = get(telemetry, "reasons");
    let instrument = name.split('_').next().unwrap();
    let reader_reason = py::or(get(reasons, "layout"), get(reasons, instrument).clone());
    if truthy(&reader_reason) {
        return reader_reason;
    }
    if name == "speed" {
        return match number(get(telemetry, name)) {
            Some(n) if n.f() >= 0. => Value::Null,
            _ => json!("invalid_numeric_value"),
        };
    }
    let (current, maximum) = (get(telemetry, &format!("{instrument}_current")), get(telemetry, &format!("{instrument}_max")));
    if current.is_null() || maximum.is_null() {
        return json!("complete_ratio_not_verified");
    }
    let (Some(current), Some(maximum)) = (number(current), number(maximum)) else {
        return json!("invalid_numeric_value");
    };
    if current.f() < 0. || maximum.f() < 0. {
        return json!("invalid_numeric_value");
    }
    if maximum.f() == 0. {
        return json!("nonpositive_maximum");
    }
    if current.f() > maximum.f() {
        return json!("current_exceeds_maximum");
    }
    Value::Null
}

/// Display projection only; never supplies the action-calibrated fields. The aggregate
/// reader's validity belongs to this image; ratios must have both sides.
pub(crate) fn game_state_ship(raw: &Value, age: Option<f64>, errors: &Map<String, Value>) -> Value {
    let raw_fields = get(raw, "fields");
    let field = get(raw_fields, "ship_telemetry");
    let missing = !py::is_dict(field);
    let telemetry = get(field, "value");
    let telemetry = if py::is_dict(telemetry) { telemetry } else { &py::NULL };
    let acquired = get(raw, "acquired_at");
    let common: Option<&str> =
        if errors.contains_key("startup") { Some("startup_status_unavailable") }
        else if errors.contains_key("actions") { Some("actions_status_unavailable") }
        else if !truthy(raw) { Some("current_image_unavailable") }
        else if missing { Some("field_missing") }
        else if !is_true(get(raw, "healthy")) { Some("image_unhealthy") }
        else if age.is_none() { Some("image_age_unknown") }
        else if !in_window(age.unwrap()) { Some("image_stale") }
        else if !is_true(get(field, "valid")) { Some("recognition_rejected") }
        else if !is_true(get(field, "fresh")) { Some("field_stale") }
        else if number(acquired).is_none()
            || !py::eq(&number(get(field, "observed_at")).map_or(Value::Null, Num::to_value), acquired) {
            Some("not_from_current_image")
        } else if !is_true(get(telemetry, "display_only")) { Some("display_telemetry_required") }
        else { None };
    let mut ship = Map::new();
    for (name, unit) in SHIP_UNITS {
        let reason = common.map_or_else(|| ship_reading_reason(name, telemetry), |r| json!(r));
        let usable = reason.is_null();
        ship.insert(name.into(), json!({"value": if usable { get(telemetry, name).clone() } else { Value::Null },
                                        "usable": usable, "reason": reason, "unit": unit, "display_only": true}));
    }
    Value::Object(ship)
}

/// Serialize the shared snapshot without evaluating a feature's readiness.
pub fn snapshot_payload(snapshot: Option<&Snapshot>, now: f64) -> Value {
    let Some(snapshot) = snapshot else { return Value::Null };
    let float = crate::pyjson::float;
    let mut fields = Map::new();
    for (name, field) in &snapshot.fields {
        fields.insert(name.clone(), json!({
            "value": if field.valid { field.value.clone() } else { Value::Null },
            "valid": field.valid, "reason": field.reason, "observed_at": float(field.observed_at),
            "fresh": in_window(now - field.observed_at)}));
    }
    let mut result = json!({
        "sequence": snapshot.sequence, "acquisition_sequence": snapshot.acquisition_sequence,
        "session_epoch": snapshot.session_epoch, "acquired_at": float(snapshot.acquired_at),
        "age_seconds": float(now - snapshot.acquired_at), "healthy": snapshot.healthy,
        "reason": snapshot.reason, "window_id": snapshot.window_id,
        "frame_size": [snapshot.frame_size.0, snapshot.frame_size.1], "fields": fields});
    if let Some(evidence) = snapshot.fields.get("ocr_evidence")
        && evidence.valid && evidence.value.is_object() {
        let calibration = get(&evidence.value, "startup_calibration");
        if calibration.is_object() {
            result.as_object_mut().unwrap().insert("layout_calibration".into(), calibration.clone());
        }
    }
    result
}

/// One source frame, per-field validity, and explicit absence of input authority.
pub fn game_state_view(snapshot: Option<&Snapshot>, now: f64) -> Value {
    let observation = snapshot_payload(snapshot, now);
    let age = number(get(&observation, "age_seconds")).map(Num::f);
    let ship = game_state_ship(&observation, age, &Map::new());
    let current = truthy(&observation) && truthy(get(&observation, "healthy")) && age.is_some_and(in_window);
    json!({"schema_version": "bsgo-game-state-v1", "server_monotonic": crate::pyjson::float(now),
           "source": "shared_snapshot_store", "read_only": true, "input_authorized": false,
           "observation": observation, "ship": ship, "target": game_state_target(&observation, age),
           "hud_layout": game_state_hud_layout(&observation, age),
           "status": if current { "current" } else { "unavailable" }})
}

/// Whether the game's HUD still sits where the native profile reads it.
fn game_state_hud_layout(raw: &Value, age: Option<f64>) -> Value {
    let field = py::or_empty(get(get(raw, "fields"), "hud_layout"));
    let value = get(&field, "value");
    if !truthy(raw) || !is_true(get(raw, "healthy")) || !age.is_some_and(in_window)
        || !is_true(get(&field, "valid")) || !py::eq(get(&field, "observed_at"), get(raw, "acquired_at"))
        || !value.is_object() {
        return json!({"status": "unverified", "reason": null, "message": null});
    }
    json!({"status": get(value, "status"), "reason": get(value, "reason"), "message": get(value, "message"),
           "consecutive_mismatch_frames": get(value, "consecutive_mismatch_frames"),
           "required_frames": get(value, "required_frames")})
}

fn game_state_target(raw: &Value, age: Option<f64>) -> Value {
    let field = py::or_empty(get(get(raw, "fields"), "selected_target"));
    let target = py::or_empty(get(&field, "value"));
    let reason: Value =
        if !truthy(raw) { json!("current_image_unavailable") }
        else if !is_true(get(raw, "healthy")) { json!("image_unhealthy") }
        else if !age.is_some_and(in_window) { json!("image_stale") }
        else if !is_true(get(&field, "valid")) || !is_true(get(&field, "fresh"))
            || !py::eq(get(&field, "observed_at"), get(raw, "acquired_at")) { json!("target_reading_unverified") }
        else {
            py::or(get(&target, "reason"),
                   if is_true(get(&target, "present")) { Value::Null } else { json!("selected_target_card_unverified") })
        };
    let mut result = Map::new();
    result.insert("present".into(), if reason.is_null() { json!(true) } else { Value::Null });
    result.insert("reason".into(), reason.clone());
    result.insert("input_authorized".into(), json!(false));
    for (name, unit) in [("current_hp", Some("hp")), ("max_hp", Some("hp")), ("distance", Some("m")), ("kind", None)] {
        let value = get(&target, name);
        let mut invalid = if name == "kind" {
            !py::eq(value, &json!("asteroid"))
        } else {
            number(value).is_none_or(|n| n.f() < 0. || (name == "max_hp" && n.f() == 0.))
        };
        if name == "current_hp" || name == "max_hp" {
            let (current, maximum) = (number(get(&target, "current_hp")), number(get(&target, "max_hp")));
            invalid = invalid || match (current, maximum) {
                (Some(c), Some(m)) => !(0. <= c.f() && c.f() <= m.f()) || m.f() <= 0.,
                _ => true,
            };
        }
        let field_reason = if truthy(&reason) { reason.clone() }
            else if invalid { json!("target_field_unverified") } else { Value::Null };
        let usable = field_reason.is_null();
        result.insert(name.into(), json!({"value": if usable { value.clone() } else { Value::Null },
            "usable": usable, "reason": field_reason, "unit": unit, "display_only": true}));
    }
    Value::Object(result)
}

/// Core-owned latest state and live pixels; mining only receives a reader.
pub struct GameObservationFeed {
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
    pub store: Arc<SnapshotStore>,
    pub frames: Arc<LiveFrameStore>,
    connected: AtomicBool,
}

impl Default for GameObservationFeed {
    fn default() -> Self {
        Self::new(Box::new(crate::clock::monotonic))
    }
}

impl GameObservationFeed {
    pub fn new(clock: Box<dyn Fn() -> f64 + Send + Sync>) -> Self {
        GameObservationFeed { clock, store: Arc::new(SnapshotStore::new(256).expect("positive capacity")),
                              frames: Arc::new(LiveFrameStore::default()), connected: AtomicBool::new(true) }
    }

    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        if self.connected() { self.store.latest() } else { None }
    }

    pub fn snapshot(&self) -> Value {
        snapshot_payload(self.latest().as_deref(), (self.clock)())
    }

    pub fn game_state_snapshot(&self) -> Value {
        game_state_view(self.latest().as_deref(), (self.clock)())
    }

    /// Python's `feed.connected = False` (the session's last step; the frames keep their reason).
    pub fn set_connected(&self, connected: bool) {
        self.connected.store(connected, Ordering::SeqCst);
    }

    pub fn disconnect(&self, reason: &str) {
        self.connected.store(false, Ordering::SeqCst);
        self.frames.disconnect(reason);
    }
}
