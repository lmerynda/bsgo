//! Read-only readiness assessment; diagnostics never grant input permission (`readiness.py`).
//!
//! `RouteAssessment` (Python's `mission.py`, a module no wave ports) lives here with the
//! only check that reads it.

use crate::events::current_field;
use crate::execution::Bindings;
use crate::state::{ObservationContext, Snapshot};
use crate::tracking::{SelectionTrack, int, portrait};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

pub const CONTROL_FIELDS: [&str; 5] = ["speed", "owned", "asteroid_selected", "target_identity", "target_portrait"];
pub const CYCLE_FIELDS: [&str; 11] = ["speed", "owned", "asteroid_selected", "target_identity", "target_portrait",
                                      "distance", "selection_revision", "scan_result", "mining_active", "inventory", "inventory_conflict"];

#[derive(Debug, Clone, PartialEq)]
pub struct RouteAssessment {
    pub context: ObservationContext,
    pub selection_revision: Option<i64>,
    pub assessed_at: f64,
    pub expires_at: f64,
    pub source: String,
    pub clear: bool,
}

impl RouteAssessment {
    pub fn new(context: ObservationContext, selection_revision: Option<i64>, assessed_at: f64, expires_at: f64,
               source: &str, clear: bool) -> Result<Self, String> {
        if !assessed_at.is_finite() || !expires_at.is_finite() || expires_at <= assessed_at || source.is_empty() {
            return Err("invalid_route_assessment".into());
        }
        Ok(RouteAssessment { context, selection_revision, assessed_at, expires_at, source: source.into(), clear })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessCheck {
    pub name: String,
    /// "ready", "blocked" or "unknown".
    pub state: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightReport {
    pub observation_sequence: Option<u64>,
    pub ready: bool,
    pub checks: Vec<ReadinessCheck>,
}

impl PreflightReport {
    pub fn blockers(&self) -> Vec<&ReadinessCheck> {
        self.checks.iter().filter(|c| c.state != "ready").collect()
    }

    pub fn plain(&self) -> Value {
        json!({"observation_sequence": self.observation_sequence, "ready": self.ready,
               "checks": self.checks.iter().map(|c| json!({"name": c.name, "state": c.state, "reason": c.reason})).collect::<Vec<_>>()})
    }
}

/// What `observation_health` finds.
#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    pub fresh: bool,
    pub control_fields: bool,
    pub owned: Option<bool>,
    pub usable: Vec<String>,
    pub rejections: IndexMap<String, String>,
}

/// Keep pipeline health, usable fields and unknown ownership distinct.
pub fn observation_health(snapshot: Option<&Snapshot>, now: f64) -> Health {
    let fresh = snapshot.is_some_and(|s| s.healthy && s.acquired_at <= s.published_at && s.published_at <= now
        && 0.0 <= now - s.acquired_at && now - s.acquired_at <= 2.0);
    let mut names: Vec<String> = CYCLE_FIELDS.iter().map(|s| s.to_string()).collect();
    if let Some(s) = snapshot {
        for name in s.fields.keys() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    let (mut usable, mut rejections) = (Vec::new(), IndexMap::new());
    for name in names {
        match current_field(snapshot, &name, now, 2.0) {
            Ok(_) => usable.push(name),
            Err(error) => {
                let field = snapshot.and_then(|s| s.fields.get(&name));
                let reason = match field {
                    Some(f) if fresh && !f.valid && f.reason.as_deref().is_some_and(|r| !r.is_empty()) => f.reason.clone().unwrap(),
                    _ => error,
                };
                rejections.insert(name, reason);
            }
        }
    }
    let mut owned = None;
    if usable.iter().any(|n| n == "owned") {
        owned = snapshot.unwrap().fields["owned"].value.as_bool();
        if owned.is_none() {
            rejections.insert("owned".into(), "invalid_ownership_type".into());
            usable.retain(|n| n != "owned");
        }
    }
    let control_fields = CONTROL_FIELDS.iter().all(|n| usable.iter().any(|u| u == n));
    Health { fresh, control_fields, owned, usable, rejections }
}

/// List every independent blocker without changing tracking or queuing input. A recognizer
/// must explicitly declare its validated fields (`capabilities`).
#[allow(clippy::too_many_arguments)]
pub fn assess_preflight(snapshot: Option<&Snapshot>, now: f64, route: Option<&RouteAssessment>, equipment: Option<&Map<String, Value>>,
                        bindings: Option<&Bindings>, track: Option<&SelectionTrack>, capabilities: Option<&Map<String, Value>>,
                        event_gap: bool) -> PreflightReport {
    let mut checks = Vec::new();
    let mut add = |name: &str, condition: bool, reason: &str, unknown: bool| {
        checks.push(ReadinessCheck { name: name.into(), state: if condition { "ready" } else if unknown { "unknown" } else { "blocked" },
                                     reason: if condition { "ok".into() } else { reason.into() } });
    };
    let value = |name: &str| current_field(snapshot, name, now, 2.0).ok().cloned();
    let health = observation_health(snapshot, now);
    let rejection = |name: &str, default: &str| health.rejections.get(name).cloned().unwrap_or_else(|| default.to_string());
    add("observation", health.fresh, "observation_unavailable", snapshot.is_none());
    add("event_history", !event_gap, "observation_event_gap", false);
    add("ownership", health.owned == Some(true),
        &if health.owned == Some(false) { "ownership_lost".to_string() } else { rejection("owned", "ownership_unknown") }, health.owned.is_none());
    let speed = value("speed");
    let speed_valid = speed.as_ref().and_then(Value::as_f64).is_some_and(|s| s.is_finite() && s >= 0.0);
    add("stopped", speed_valid && speed.as_ref().and_then(Value::as_f64) == Some(0.0),
        &if speed_valid { "preflight_requires_stop".to_string() } else { rejection("speed", "invalid_speed") }, speed.is_none());
    let (selected, identity, cells) = (value("asteroid_selected"), value("target_identity"), value("target_portrait"));
    let mut selection_ok = selected == Some(Value::Bool(true)) && identity.as_ref().and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        && cells.as_ref().and_then(portrait).is_some();
    if let Some(track) = track {
        selection_ok = selection_ok && track.continuity == "confirmed" && snapshot.is_some_and(|s| track.context == s.context());
    }
    add("selection", selection_ok, "selection_unavailable", selected.is_none());
    let distance = value("distance");
    add("distance", distance.as_ref().and_then(Value::as_f64).is_some_and(|d| d.is_finite() && d >= 0.0),
        &rejection("distance", "invalid_distance"), distance.is_none());
    let revision = value("selection_revision");
    let revision_int = revision.as_ref().and_then(int).filter(|r| *r >= 0);
    add("selection_revision", revision_int.is_some(), &rejection("selection_revision", "invalid_selection_revision"), revision.is_none());
    let established = track.map(|t| t.established_at).unwrap_or_else(|| snapshot.map_or(now, |s| s.acquired_at));
    let route_ok = match (route, snapshot) {
        (Some(route), Some(snapshot)) => selection_ok && revision_int.is_some() && route.clear
            && route.context == snapshot.context() && route.selection_revision == revision_int
            && route.assessed_at <= now && now < route.expires_at && route.assessed_at >= established - 2.0
            && (route.source != "synthetic" || snapshot.window_id.starts_with("synthetic:")),
        _ => false,
    };
    add("route", route_ok, "route_evidence_unavailable", route.is_none());
    let equipment_ok = equipment.is_some_and(|e| e.get("configured") == Some(&Value::Bool(true))
        && matches!(e.get("resource").and_then(Value::as_str), Some("Water" | "Tylium")));
    add("equipment", equipment_ok, "equipment_unavailable", false);
    for operation in ["maximum_throttle", "idle_throttle", "scan", "start_mining"] {
        let binding = bindings.and_then(|b| b.get(operation));
        let valid = binding.is_some_and(|b| !b.key.is_empty());
        let native_mismatch = valid && binding.unwrap().synthetic_only && snapshot.is_some_and(|s| !s.window_id.starts_with("synthetic:"));
        add(&format!("binding:{operation}"), valid && !native_mismatch,
            if native_mismatch { "synthetic_binding_on_other_surface" } else { "missing_binding" }, false);
    }
    for name in CYCLE_FIELDS {
        let supported = capabilities.and_then(|c| c.get(name));
        add(&format!("recognizer:{name}"), supported == Some(&Value::Bool(true)),
            if supported == Some(&Value::Bool(false)) { "recognizer_not_validated" } else { "recognizer_capability_unreported" },
            supported.is_none_or(Value::is_null));
    }
    let ready = checks.iter().all(|c| c.state == "ready");
    PreflightReport { observation_sequence: snapshot.map(|s| s.sequence), ready, checks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::synthetic_bindings;
    use crate::state::FieldValue;
    use crate::tracking::tests::snapshot;

    #[test]
    fn an_empty_observation_lists_every_blocker_as_unknown_or_blocked() {
        let report = assess_preflight(None, 5.0, None, None, None, None, None, false);
        assert!(!report.ready);
        assert_eq!(report.observation_sequence, None);
        let states: Vec<(&str, &str)> = report.checks.iter().take(4).map(|c| (c.name.as_str(), c.state)).collect();
        assert_eq!(states, [("observation", "unknown"), ("event_history", "ready"), ("ownership", "unknown"), ("stopped", "unknown")]);
        assert_eq!(report.checks[2].reason, "observation_unavailable");
        assert_eq!(report.checks.len(), 3 + 5 + 1 + 4 + 11);
    }

    #[test]
    fn a_complete_synthetic_observation_is_ready() {
        let mut s = snapshot(4, 10.0, &[("speed", json!(0)), ("owned", json!(true)), ("asteroid_selected", json!(true)),
            ("target_identity", json!("asteroid:a")), ("target_portrait", json!(vec![1; 144])), ("distance", json!(1500.5)),
            ("selection_revision", json!(2)), ("scan_result", json!({})), ("mining_active", json!(false)),
            ("inventory", json!({"Water": 1})), ("inventory_conflict", json!(false))]);
        s.window_id = "synthetic:1".into();
        let route = RouteAssessment::new(s.context(), Some(2), 9.5, 20.0, "synthetic", true).unwrap();
        let equipment = json!({"configured": true, "resource": "Water"});
        let capabilities: Map<String, Value> = CYCLE_FIELDS.iter().map(|n| (n.to_string(), json!(true))).collect();
        let report = assess_preflight(Some(&s), 10.0, Some(&route), equipment.as_object(), Some(&synthetic_bindings()), None,
                                      Some(&capabilities), false);
        assert!(report.ready, "{:?}", report.blockers());
        s.window_id = "hwnd:1".into();
        let report = assess_preflight(Some(&s), 10.0, Some(&route), equipment.as_object(), Some(&synthetic_bindings()), None,
                                      Some(&capabilities), false);
        let blocked: Vec<(&str, &str)> = report.blockers().iter().map(|c| (c.name.as_str(), c.reason.as_str())).collect();
        assert_eq!(blocked, [("route", "route_evidence_unavailable"), ("binding:scan", "synthetic_binding_on_other_surface"),
                             ("binding:start_mining", "synthetic_binding_on_other_surface")]);
    }

    #[test]
    fn health_keeps_a_fresh_fields_own_reason_and_a_non_bool_owner_unknown() {
        let mut s = snapshot(1, 10.0, &[("owned", json!("yes")), ("speed", json!(3))]);
        s.fields.insert("distance".into(), FieldValue::invalid(10.0, Some("distance_glyphs_unread")).unwrap());
        let health = observation_health(Some(&s), 10.5);
        assert!(health.fresh && !health.control_fields);
        assert_eq!(health.owned, None);
        assert_eq!(health.rejections["owned"], "invalid_ownership_type");
        assert_eq!(health.rejections["distance"], "distance_glyphs_unread");
        assert_eq!(health.rejections["scan_result"], "field_unavailable:scan_result");
        assert_eq!(health.usable, ["speed"]);
    }
}
