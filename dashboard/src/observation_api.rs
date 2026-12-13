//! Versioned, read-only projection of the cockpit's current controller data
//! (`observation_api.py`).
//!
//! Provider snapshots arrive as JSON-shaped values and keep Python's dict semantics
//! (see `game_observation::py`). Times are `Num` so an int `collected_at` stays an int
//! in the body, as in Python. `safe_json` is implicit: a nonfinite number becomes null
//! when it is written into a value.

use crate::game_observation::py::{self, Num, get, get_or, is_true, number, truthy};
use crate::game_observation::{SHIP_UNITS, game_state_ship};
use serde_json::{Map, Value, json};
use std::sync::OnceLock;


pub const SCHEMA_VERSION: &str = "bsgo-observation-v1";
pub const MAX_IMAGE_AGE_SECONDS: f64 = 2.0;
pub const UNITS: [(&str, &str); 6] = [("distance", "m"), ("speed", "m/s"), ("hull_current", "hp"), ("hull_max", "hp"),
                                      ("target_current_hp", "hp"), ("target_max_hp", "hp")];
pub const DISPLAY_FIELDS: [&str; 8] = ["distance", "speed", "asteroid_selected", "target_identity",
                                       "hull_current", "hull_max", "target_current_hp", "target_max_hp"];

fn unit(name: &str) -> Option<&'static str> {
    UNITS.iter().find(|(n, _)| *n == name).map(|(_, u)| *u)
}

fn assessments(name: &str) -> Value {
    match name {
        "scan_selected" | "auto_scan_selected" | "scan_field" => json!(["safe_stopped_scene"]),
        "approach_current_target" => json!(["clear_corridor", "aligned_heading", "safe_stopped_scene", "flight_point"]),
        _ => json!([]),
    }
}

fn semantic_reason(name: &str, value: &Value, fields: &Value) -> Option<&'static str> {
    if name == "selected_scan_resource" {
        if !["Water", "Titanium", "Tylium", "empty"].iter().any(|r| py::eq(value, &json!(r))) {
            return Some("unsupported_resource");
        }
        let marker = get(fields, "selected_marker_scan_state");
        let resource = get(fields, name);
        if !is_true(get(marker, "valid")) || !is_true(get(marker, "fresh"))
            || !py::eq(get(marker, "observed_at"), get(resource, "observed_at"))
            || semantic_reason("selected_marker_scan_state", get(marker, "value"), fields).is_some() {
            return Some("selected_scan_appearance_unverified");
        }
    }
    if name == "selected_marker_scan_state" {
        if !py::eq(value, &json!("scanned")) {
            return Some("unsupported_scan_state");
        }
        let selected = get(fields, "asteroid_selected");
        let marker = get(fields, name);
        if !is_true(get(selected, "value")) || !is_true(get(selected, "valid")) || !is_true(get(selected, "fresh"))
            || !py::eq(get(selected, "observed_at"), get(marker, "observed_at")) {
            return Some("selected_asteroid_unverified");
        }
    }
    if unit(name).is_some() {
        let Some(numeric) = number(value).filter(|n| n.f() >= 0.) else { return Some("invalid_numeric_value") };
        if (name == "hull_max" || name == "target_max_hp") && numeric.f() == 0. {
            return Some("nonpositive_maximum");
        }
        let maximum_name = match name {
            "hull_current" => Some("hull_max"),
            "target_current_hp" => Some("target_max_hp"),
            _ => None,
        };
        let maximum = maximum_name.map_or(&py::NULL, |m| get(fields, m));
        if let Some(limit) = number(get(maximum, "value"))
            && is_true(get(maximum, "valid")) && numeric.f() > limit.f() {
            return Some("current_exceeds_maximum");
        }
    }
    None
}

/// `datetime.now(timezone.utc).isoformat()`.
fn utc_isoformat() -> String {
    let now = chrono::Utc::now();
    let micros = now.timestamp_subsec_micros();
    if micros == 0 {
        now.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        format!("{}.{micros:06}+00:00", now.format("%Y-%m-%dT%H:%M:%S"))
    }
}

/// Normalize one collection; no history lookup, focus, input or start request.
///
/// Providers publish independently, so this reports its collection interval rather
/// than claiming an atomic snapshot across them.
pub fn observation_snapshot(startup: &Value, mode: &Value, actions: &Value, collected_at: Num, started_at: Num,
                            actions_collected_at: Option<Num>, source_errors: Option<&Map<String, Value>>) -> Value {
    let errors = source_errors.cloned().unwrap_or_default();
    let connected = py::eq(get(startup, "phase"), &json!("connected"));
    let ownership = py::or_empty(get(actions, "ownership"));
    let raw = if connected { get(actions, "current_observation") } else { &py::NULL };
    let raw = if raw.is_object() { raw.clone() } else { json!({}) };
    let mut age = number(get(&raw, "age_seconds"));
    if let (Some(a), Some(collected)) = (age, actions_collected_at) {
        age = Some(a.add(collected_at.sub(collected).max0()));
    }
    let in_window = |a: Option<Num>| a.is_some_and(|a| (0. ..MAX_IMAGE_AGE_SECONDS).contains(&a.f()));
    let fresh_image = truthy(&raw) && is_true(get(&raw, "healthy")) && in_window(age);
    let raw_fields = py::or_empty(get(&raw, "fields"));
    let mut names: Vec<String> = DISPLAY_FIELDS.iter().map(|n| n.to_string()).collect();
    for name in py::object(&raw_fields).keys() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let mut fields = Map::new();
    for name in &names {
        let field = get(&raw_fields, name);
        let missing = !field.is_object();
        let field = if missing { &py::NULL } else { field };
        let reason: Option<&str> =
            if !truthy(&raw) { Some("current_image_unavailable") }
            else if missing { Some("field_missing") }
            else if !is_true(get(&raw, "healthy")) { Some("image_unhealthy") }
            else if age.is_none() { Some("image_age_unknown") }
            else if !in_window(age) { Some("image_stale") }
            else if !is_true(get(field, "valid")) { Some("recognition_rejected") }
            else if !is_true(get(field, "fresh")) { Some("field_stale") }
            else if !py::eq(get(field, "observed_at"), get(&raw, "acquired_at")) { Some("not_from_current_image") }
            else if (name == "selected_marker_scan_state" || name == "selected_scan_resource")
                && !py::eq(get(&raw, "frame_size"), &json!([2560, 1440])) {
                Some("unsupported_selected_marker_frame_geometry")
            } else { semantic_reason(name, get(field, "value"), &raw_fields) };
        fields.insert(name.clone(), json!({
            "value": if reason.is_none() { get(field, "value").clone() } else { Value::Null },
            "usable": reason.is_none(), "reason": reason,
            "recognition_valid": is_true(get(field, "valid")),
            "reader_reason": get(field, "reason"), "observed_at": get(field, "observed_at"), "unit": unit(name)}));
    }
    let issue_count = truthy(&raw).then(|| fields.values().filter(|f| !is_true(&f["usable"])).count());
    let owner_known = truthy(get(actions, "attached_controller")) && ownership.as_object().is_some_and(|o| o.contains_key("owner"))
        && !errors.contains_key("actions");
    let owner = get(&ownership, "owner").clone();
    let input_owner = if owner_known { py::or(&owner, json!(if connected { "human" } else { "unknown" })) } else { json!("unknown") };
    let mut routine_name = if owner_known { owner.clone() } else { Value::Null };
    let raw_routines = py::or_empty(get(actions, "routines"));
    if !truthy(&routine_name) && is_true(get(get(&raw_routines, "auto_scan_selected"), "active")) {
        routine_name = json!("auto_scan_selected");
    }
    let active = if truthy(&routine_name) {
        routine_name.as_str().map_or(json!({}), |n| get_or(&raw_routines, n, json!({})))
    } else { json!({}) };
    let context = py::or_empty(get(actions, "assessment_context"));
    let expires_at = number(get(&context, "expires_at"));
    let reading = |name: &str| fields.get(name).map_or(Value::Null, |f| f["value"].clone());
    let usable = |name: &str| fields.get(name).is_some_and(|f| is_true(&f["usable"]));
    let distance = number(&reading("distance"));
    let identity = reading("target_identity");
    let (hull_current, hull_max) = (number(&reading("hull_current")), number(&reading("hull_max")));
    let compatible = DISPLAY_FIELDS.iter().filter(|n| **n != "target_current_hp").all(|n| usable(n))
        && is_true(&reading("asteroid_selected")) && py::eq(&reading("speed"), &json!(0))
        && distance.is_some_and(|d| d.f() > 0.)
        && identity.as_str().is_some_and(|s| !s.is_empty())
        && matches!((hull_current, hull_max), (Some(c), Some(m)) if c.f() >= 0.5 * m.f());
    let context_fresh = fresh_image && compatible && truthy(get(&context, "token")) && truthy(get(&context, "context_key"))
        && expires_at.is_some_and(|e| collected_at.f() < e.f());
    let mut blockers: Vec<Value> = Vec::new();
    blockers.extend(errors.keys().map(|name| json!(format!("{name}_status_unavailable"))));
    if !connected {
        blockers.push(py::or(get(startup, "reason"), json!("game_not_connected")));
    }
    if is_true(get(mode, "pending")) {
        blockers.push(json!("mode_handover_pending"));
    }
    let manual = py::eq(get(mode, "actual_mode"), &json!("manual"));
    if !manual {
        blockers.push(json!("manual_mode_required"));
    }
    if !fresh_image {
        blockers.push(json!("current_image_unavailable_or_stale"));
    }
    if ["stopping", "faulted"].iter().any(|s| py::eq(get(&ownership, "state"), &json!(s))) {
        blockers.push(json!("input_cleanup_unresolved"));
    }
    let (phase, processing, waiting, next_step) = if truthy(&active) {
        (py::or(get(&active, "phase"), py::or(get(&active, "state"), json!("active"))),
         get(&active, "processing").clone(), get(&active, "waiting_for").clone(), get(&active, "expected_next_step").clone())
    } else {
        let phase = if !errors.is_empty() { json!("status_unavailable") }
            else if !connected { get_or(startup, "phase", json!("unknown")) } else { json!("idle") };
        let waiting = blockers.first().cloned().unwrap_or(json!("explicit_routine_request_and_assessment"));
        let next_step = if !errors.is_empty() { "restore current controller status" }
            else if !connected { "restore game connection, then read fresh state" }
            else if !fresh_image { "wait for a fresh image" }
            else { "choose a routine and assess its current scene before an explicit Start" };
        (phase, Value::Null, waiting, json!(next_step))
    };
    let any_active = py::object(&raw_routines).values().any(|row| is_true(get(row, "active")));
    let point = get(&context, "wheel_point");
    let point_known = point.as_array().is_some_and(|p| p.len() == 2 && p.iter().all(|v| number(v).is_some_and(|n| n.f() >= 0.)));
    let mut routines = Map::new();
    for (name, item) in py::object(&raw_routines) {
        let mut reasons = blockers.clone();
        if truthy(get(&item, "reason")) {
            reasons.push(item["reason"].clone());
        }
        if name == "approach_current_target" && !point_known {
            reasons.push(json!("configured_flight_point_required"));
        }
        if !context_fresh {
            reasons.push(json!("fresh_assessment_context_required"));
        }
        let machine_ready = errors.is_empty() && connected && manual && !is_true(get(mode, "pending"))
            && is_true(get(&item, "available")) && is_true(get(&item, "ready")) && context_fresh
            && !truthy(&owner) && !any_active && (name != "approach_current_target" || point_known);
        let mut row: Map<String, Value> = py::object(&item).into_iter()
            .filter(|(k, _)| k != "ready" && k != "start_allowed").collect();
        row.insert("machine_ready".into(), json!(machine_ready));
        row.insert("blockers".into(), Value::Array(py::unique(reasons)));
        row.insert("required_assessments".into(), assessments(&name));
        row.insert("assessments_verified_by_api".into(), json!(false));
        routines.insert(name, Value::Object(row));
    }
    let status = if !truthy(&raw) || errors.contains_key("actions") { "unavailable" }
        else if !errors.is_empty() || !fresh_image || issue_count.is_some_and(|n| n > 0) { "degraded" } else { "ok" };
    let assessment_context = if context_fresh {
        let mut map = Map::new();
        for key in ["context_key", "observation_sequence", "acquired_at", "expires_at", "window_id",
                    "target_identity", "wheel_point", "flight_point_description", "view_assurance"] {
            map.insert(key.into(), get(&context, key).clone());
        }
        map.insert("remaining_seconds".into(), expires_at.unwrap().sub(collected_at).max0().to_value());
        map.insert("human_assessments_verified".into(), json!(false));
        Value::Object(map)
    } else { Value::Null };
    let mut evidence = Map::new();
    for key in ["last_input_intent", "last_input_delivery", "last_confirmed_effect"] {
        evidence.insert(key.into(), get(actions, key).clone());
    }
    evidence.insert("input_delivery_proves_game_effect".into(), json!(false));
    json!({
        "schema_version": SCHEMA_VERSION,
        "generated_at_utc": utc_isoformat(),
        "server_monotonic": collected_at.to_value(), "status": status, "source_errors": errors,
        "collection": {"started_monotonic": started_at.to_value(), "finished_monotonic": collected_at.to_value(),
                       "atomic": false, "source": "current_controller", "history_used": false},
        "connection": {"phase": get_or(startup, "phase", json!("unknown")), "reason": get(startup, "reason"),
                       "instance_id": get(startup, "instance_id"), "game": get(startup, "game"),
                       "retry_available": is_true(get(startup, "retry_available"))},
        "control": {"actual_mode": get_or(mode, "actual_mode", json!("unknown")),
                    "requested_mode": get(mode, "requested_mode"), "mode_pending": get(mode, "pending"),
                    "autopilot_available": is_true(get(mode, "autopilot_available")),
                    "input_owner": input_owner,
                    "ownership": if owner_known { ownership.clone() } else { Value::Null },
                    "input_delivery_enabled": get(actions, "app_control_enabled"),
                    "routine_decisions_enabled": get(actions, "routine_decisions_enabled"),
                    "mission_decisions_owner": get_or(mode, "mission_decisions_owner", json!("unknown"))},
        "observation": {"available": truthy(&raw), "healthy": get(&raw, "healthy"), "fresh": fresh_image,
                        "sequence": get(&raw, "sequence"), "window_id": get(&raw, "window_id"),
                        "acquired_at": get(&raw, "acquired_at"), "age_seconds": age.map_or(Value::Null, Num::to_value),
                        "max_age_seconds": MAX_IMAGE_AGE_SECONDS,
                        "valid_for_seconds": if fresh_image {
                            Num::Float(MAX_IMAGE_AGE_SECONDS).sub(age.unwrap()).max0().to_value() } else { json!(0) },
                        "fields": fields, "issue_count": issue_count},
        "game_state": {"ship": game_state_ship(&raw, age.map(Num::f), &errors)},
        "state_machine": {"routine": routine_name, "phase": phase, "processing": processing,
                          "waiting_for": waiting, "expected_next_step": next_step,
                          "blockers": py::unique(blockers)},
        "routines": routines,
        "assessment_context": assessment_context,
        "evidence": evidence,
        "synthetic": is_true(get(startup, "synthetic")) || is_true(get(actions, "synthetic_demo")),
        "capabilities": {"read_only": true, "radar_interpretation": false,
                         "nearby_discovery": false, "history_in_live_observation": false},
        "links": {"schema": "/api/observation/schema", "startup": "/api/startup",
                  "mode": "/api/control-mode", "actions": "/api/manual-actions",
                  "history": "/api/status", "runs": "/api/runs",
                  "retained_image": "/api/image", "failure_sidecar": "/api/sidecar"},
    })
}

/// The JSON schema served at `/api/observation/schema`.
pub fn observation_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let mut ship = Map::new();
        for (name, unit) in SHIP_UNITS {
            ship.insert(name.into(), json!({"type": "object", "required": ["value", "usable", "reason", "unit", "display_only"],
                "properties": {"value": {"type": ["number", "null"]}, "usable": {"type": "boolean"},
                               "reason": {"type": ["string", "null"]}, "unit": {"const": unit},
                               "display_only": {"const": true}}}));
        }
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "BSGO current observation v1",
            "description": "Read-only cockpit data. Unknown values are null; no historical fallback. Providers are sampled independently; collection.atomic is false. game_state contains display-only readings independent of asteroid action calibration; routine readiness uses observation.fields only.",
            "type": "object",
            "required": ["schema_version", "generated_at_utc", "server_monotonic", "status", "source_errors",
                         "collection", "connection", "control", "observation", "state_machine", "routines",
                         "assessment_context", "evidence", "synthetic", "capabilities", "links"],
            "properties": {
                "schema_version": {"const": SCHEMA_VERSION},
                "generated_at_utc": {"type": "string", "format": "date-time"},
                "server_monotonic": {"type": "number"},
                "status": {"enum": ["ok", "degraded", "unavailable"]},
                "source_errors": {"type": "object"},
                "collection": {"type": "object", "properties": {
                    "atomic": {"const": false}, "history_used": {"const": false}}},
                "connection": {"type": "object"}, "control": {"type": "object"},
                "observation": {"type": "object", "required": ["fresh", "fields", "valid_for_seconds"],
                                "properties": {"fresh": {"type": "boolean"},
                                    "fields": {"type": "object", "additionalProperties": {"type": "object",
                                        "required": ["value", "usable", "reason", "recognition_valid", "reader_reason", "observed_at", "unit"],
                                        "properties": {"usable": {"type": "boolean"},
                                                       "reason": {"type": ["string", "null"]}}}},
                                    "valid_for_seconds": {"type": "number", "minimum": 0}}},
                "game_state": {"type": "object", "required": ["ship"], "properties": {
                    "ship": {"type": "object", "required": SHIP_UNITS.map(|(n, _)| n), "properties": ship}}},
                "state_machine": {"type": "object", "required": ["routine", "phase", "processing",
                                    "waiting_for", "expected_next_step", "blockers"]},
                "routines": {"type": "object"}, "assessment_context": {"type": ["object", "null"]},
                "evidence": {"type": "object", "properties": {"input_delivery_proves_game_effect": {"const": false}}},
                "synthetic": {"type": "boolean"}, "capabilities": {"type": "object"}, "links": {"type": "object"},
            },
        })
    })
}
