//! Input-free Manual toggle for scanning the target the human selected (`selected_scan_toggle.py`).
//!
//! Unknown scan state can justify one scan intention, never an 'unscanned' claim.
//! An image-known scanned marker suppresses that track. No nearby discovery,
//! selection, navigation or scan-effect proof is supplied by this scheduler.
//!
//! Deviations: `isinstance(snapshot, Snapshot)` / `isinstance(track, SelectionTrack)` are
//! `Option`s; portraits are JSON arrays (Python required tuples, which every reader publishes).

use crate::exception::Exception;
use crate::state::{ObservationContext, Snapshot};
use crate::stationary_scan::stationary_scan_values;
use crate::tracking::{SelectionTrack, portrait, portrait_difference};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct ScanToggleDecision {
    pub action: String,
    pub reason: String,
    pub track_id: Option<u64>,
    pub request_id: Option<String>,
    pub scan_state: String,
}

impl ScanToggleDecision {
    pub fn new(action: &str, reason: &str) -> Self {
        ScanToggleDecision { action: action.into(), reason: reason.into(), track_id: None, request_id: None,
                             scan_state: "unknown".into() }
    }

    fn track(action: &str, reason: &str, track_id: u64) -> Self {
        ScanToggleDecision { track_id: Some(track_id), ..ScanToggleDecision::new(action, reason) }
    }
}

/// `require_stopped=False` is the scan aid while the player flies: Z does not
/// move the ship, so speed and hull no longer hold a scan back.
pub struct SelectedScanToggle {
    pub scanner_distance: f64,
    pub require_stopped: bool,
    pub enabled: bool,
    generation: u64,
    serial: u64,
    context: Option<ObservationContext>,
    last_acquired_at: Option<f64>,
    last_target: Option<(String, Vec<i64>)>,
    last_track: Option<u64>,
    suppressed_track: Option<u64>,
    gap: Option<String>,
    context_gap: bool,
    pending: Option<(u64, String)>,
    last_result: Option<Map<String, Value>>,
    attempts: u64,
    delivered: u64,
}

fn is_number(value: &Value) -> bool {
    value.is_number()
}

fn track_portrait_ok(cells: &[i64]) -> bool {
    cells.len() == 144 && cells.iter().all(|v| (0..=7).contains(v))
}

impl SelectedScanToggle {
    pub fn new(scanner_distance: f64, require_stopped: bool) -> Result<Self, Exception> {
        if !scanner_distance.is_finite() || scanner_distance <= 0.0 {
            return Err(Exception::value("scanner_distance"));
        }
        Ok(SelectedScanToggle {
            scanner_distance, require_stopped, enabled: false, generation: 0, serial: 0, context: None,
            last_acquired_at: None, last_target: None, last_track: None, suppressed_track: None, gap: None,
            context_gap: false, pending: None, last_result: None, attempts: 0, delivered: 0,
        })
    }

    pub fn start(&mut self) -> Result<(), Exception> {
        if !self.enabled {
            self.restart()?;
        }
        Ok(())
    }

    pub fn restart(&mut self) -> Result<(), Exception> {
        if self.pending.is_some() {
            return Err(Exception::runtime("scan_action_still_pending_cleanup"));
        }
        self.enabled = true;
        self.generation += 1;
        self.context = None;
        self.last_target = None;
        self.last_track = None;
        self.suppressed_track = None;
        self.last_acquired_at = None;
        self.gap = None;
        self.context_gap = false;
        self.attempts = 0;
        self.delivered = 0;
        self.last_result = None;
        Ok(())
    }

    /// A native executor must still cancel/drain its outstanding scanner job.
    /// Do not discard its reservation or claim ownership was released.
    pub fn stop(&mut self) {
        self.enabled = false;
    }

    fn blocked(&mut self, reason: &str) -> ScanToggleDecision {
        if self.gap.is_none() {
            self.gap = Some(reason.into());
        }
        ScanToggleDecision::new("blocked", reason)
    }

    pub fn evaluate(&mut self, snapshot: Option<&Snapshot>, selection_track: Option<&SelectionTrack>,
                    marker_scan_state: &str, now: f64) -> Result<ScanToggleDecision, Exception> {
        if !["unknown", "unscanned", "scanned"].contains(&marker_scan_state) {
            return Err(Exception::value("marker_scan_state"));
        }
        if !now.is_finite() {
            return Err(Exception::value("now"));
        }
        if !self.enabled {
            return Ok(ScanToggleDecision::new("disabled", "selected_scan_toggle_off"));
        }
        let snapshot = match snapshot {
            Some(s) if s.healthy && 0.0 <= now - s.acquired_at && now - s.acquired_at < 2.0 => s,
            _ => return Ok(self.blocked("fresh_healthy_image_required")),
        };
        let context = snapshot.context();
        match &self.context {
            None => self.context = Some(context.clone()),
            Some(known) if *known != context => {
                self.context_gap = true;
                return Ok(self.blocked("capture_context_changed_restart_required"));
            }
            _ => {}
        }
        // Observe continuously even while the executor is scanning. A fresh
        // frame after a missing interval does not itself restore continuity.
        if let Some(last) = self.last_acquired_at
            && !(0.0 <= snapshot.acquired_at - last && snapshot.acquired_at - last <= 2.0)
            && self.gap.is_none() {
            self.gap = Some("selected_image_continuity_interval_lost".into());
        }
        self.last_acquired_at = Some(snapshot.acquired_at);

        let decision = (|| -> Result<Result<(u64, ScanToggleDecision), u64>, String> {
            let field = |name: &str| -> Result<Value, String> {
                match snapshot.fields.get(name) {
                    Some(v) if v.valid && v.observed_at == snapshot.acquired_at
                        && 0.0 <= now - v.observed_at && now - v.observed_at < 2.0 => Ok(v.value.clone()),
                    _ => {
                        if let Some(scanner) = stationary_scan_values(Some(snapshot), now)
                            && let Some(value) = scanner.get(name) {
                            return Ok(value.clone());
                        }
                        Err(format!("invalid_or_stale_{name}"))
                    }
                }
            };
            let selected = field("asteroid_selected")?;
            if selected == Value::Bool(false) {
                if !self.context_gap {
                    self.last_target = None;
                    self.last_track = None;
                    self.suppressed_track = None;
                    self.gap = None;
                }
                return Ok(Ok((0, ScanToggleDecision::new("wait", "observed_selected_target_loss"))));
            }
            if selected != Value::Bool(true) {
                return Err("selected_asteroid_image_required".into());
            }
            let (signature, cells) = (field("target_identity")?, field("target_portrait")?);
            let (Some(signature), Some(cells)) = (signature.as_str().filter(|s| !s.is_empty()), portrait(&cells)) else {
                return Err("selected_image_signature_required".into());
            };
            let track = match selection_track {
                Some(t) if t.track_id >= 1 && t.continuity == "confirmed" && t.context == context
                    && t.last_evidence_at == snapshot.acquired_at && t.established_at.is_finite()
                    && t.established_at <= snapshot.acquired_at && t.signature == signature
                    && track_portrait_ok(&t.portrait) && portrait_difference(&t.portrait, &cells) <= 0.75 => t,
                _ => return Err("fresh_confirmed_local_selection_track_required".into()),
            };
            let changed = self.last_target.as_ref().is_some_and(|(last_signature, last_cells)|
                signature != last_signature || portrait_difference(&cells, last_cells) > 0.75);
            if changed && !self.context_gap {
                self.gap = None;
                self.suppressed_track = None;
            } else if self.last_track.is_some_and(|last| last != track.track_id) {
                return Ok(Err(0));
            }
            if self.gap.is_some() {
                return Ok(Ok((0, ScanToggleDecision::new("blocked",
                    "continuity_gap_restart_or_observed_target_change_required"))));
            }
            self.last_target = Some((signature.to_string(), cells));
            self.last_track = Some(track.track_id);
            let distance = field("distance")?;
            if !is_number(&distance) || distance.as_f64().unwrap() <= 0.0 {
                return Err("invalid_numeric_distance".into());
            }
            // Flying, speed and hull are not read at all: one unreadable speed
            // frame (live 4K at 30 m/s) must not turn into a continuity gap.
            if self.require_stopped {
                let values = [("speed", field("speed")?), ("hull_current", field("hull_current")?),
                              ("hull_max", field("hull_max")?)];
                for (name, value) in &values {
                    if !is_number(value) {
                        return Err(format!("invalid_numeric_{name}"));
                    }
                }
                let [speed, hull, maximum] = values.map(|(_, v)| v.as_f64().unwrap());
                if speed < 0.0 || hull <= 0.0 || maximum <= 0.0 || hull > maximum {
                    return Err("invalid_selected_ship_or_range_values".into());
                }
                if speed != 0.0 {
                    return Ok(Ok((0, ScanToggleDecision::track("wait", "stationary_ship_required", track.track_id))));
                }
                if hull != maximum {
                    return Ok(Ok((0, ScanToggleDecision::track("wait", "full_hull_required", track.track_id))));
                }
            }
            if distance.as_f64().unwrap() > self.scanner_distance {
                return Ok(Ok((0, ScanToggleDecision::track("wait", "selected_target_outside_scanner_range", track.track_id))));
            }
            Ok(Ok((track.track_id, ScanToggleDecision::new("go", ""))))
        })();
        let track_id = match decision {
            Err(reason) => return Ok(self.blocked(&reason)),
            Ok(Err(_)) => return Ok(self.blocked("new_track_without_observed_target_change_restart_required")),
            Ok(Ok((_, early))) if early.action != "go" => return Ok(early),
            Ok(Ok((track_id, _))) => track_id,
        };
        if let Some((pending_track, request_id)) = &self.pending {
            return Ok(ScanToggleDecision { request_id: Some(request_id.clone()),
                ..ScanToggleDecision::track("wait", "scanner_action_pending_cleanup", *pending_track) });
        }
        if marker_scan_state == "scanned" {
            self.suppressed_track = Some(track_id);
            return Ok(ScanToggleDecision { scan_state: "scanned".into(),
                ..ScanToggleDecision::track("wait", "selected_marker_image_known_scanned", track_id) });
        }
        if self.suppressed_track == Some(track_id) {
            return Ok(ScanToggleDecision { scan_state: marker_scan_state.into(),
                ..ScanToggleDecision::track("wait", "selected_track_already_attempted_or_image_scanned", track_id) });
        }
        self.serial += 1;
        self.attempts += 1;
        let request_id = format!("selected-scan-{}-{}", self.generation, self.serial);
        self.suppressed_track = Some(track_id);
        self.pending = Some((track_id, request_id.clone()));
        let reason = if marker_scan_state == "unknown" { "one_scan_for_selected_unknown_state" }
                     else { "one_scan_for_image_reviewed_unscanned_state" };
        Ok(ScanToggleDecision { action: "scan".into(), reason: reason.into(), track_id: Some(track_id),
                                request_id: Some(request_id), scan_state: marker_scan_state.into() })
    }

    /// This input-free scheduler has no image proof of an effect. The caller's
    /// boolean is never promoted into evidence; classification is separate.
    pub fn record_result(&mut self, request_id: Option<&str>, delivered: bool, _scan_effect_verified: bool)
        -> Result<(), Exception> {
        let Some((track_id, pending_id)) = self.pending.clone().filter(|(_, id)| Some(id.as_str()) == request_id) else {
            return Err(Exception::value("matching_pending_scan_result_required"));
        };
        let mut result = Map::new();
        result.insert("track_id".into(), json!(track_id));
        result.insert("request_id".into(), json!(pending_id));
        result.insert("delivered".into(), json!(delivered));
        result.insert("scan_effect_verified".into(), json!(false));
        result.insert("reason".into(), json!("scan_delivery_recorded_effect_unverified"));
        self.last_result = Some(result);
        self.delivered += delivered as u64;
        self.pending = None;
        Ok(())
    }

    pub fn status(&self) -> Map<String, Value> {
        let pending = self.pending.as_ref().map_or(Value::Null, |(track, id)| json!({"track_id": track, "request_id": id}));
        let mut status = Map::new();
        status.insert("enabled".into(), json!(self.enabled));
        status.insert("scope".into(), json!("human_selected_target_only"));
        status.insert("nearby_discovery_supported".into(), json!(false));
        status.insert("native_input_owned".into(), json!(false));
        status.insert("continuity_blocker".into(), json!(self.gap));
        status.insert("pending".into(), pending);
        status.insert("suppressed_track_id".into(), json!(self.suppressed_track));
        status.insert("attempts".into(), json!(self.attempts));
        status.insert("delivered".into(), json!(self.delivered));
        status.insert("last_result".into(), self.last_result.clone().map_or(Value::Null, Value::Object));
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::FieldValue;
    use indexmap::IndexMap;

    fn snapshot(sequence: u64, at: f64, values: &[(&str, Value)]) -> Snapshot {
        let mut fields: IndexMap<String, FieldValue> = IndexMap::new();
        for (name, value) in [("speed", json!(0)), ("distance", json!(1000)), ("asteroid_selected", json!(true)),
                              ("target_identity", json!("asteroid:hp:3900")), ("target_portrait", json!(vec![3; 144])),
                              ("target_max_hp", json!(3900)), ("hull_current", json!(5005)), ("hull_max", json!(5005))] {
            fields.insert(name.into(), FieldValue::new(value, at).unwrap());
        }
        for (name, value) in values {
            fields.insert(name.to_string(), FieldValue::new(value.clone(), at).unwrap());
        }
        let mut row = Snapshot::new(sequence, 1, sequence, at, at, "largehud-20261003", (4, 3), fields);
        row.window_id = "42:17".into();
        row
    }

    fn track(row: &Snapshot, id: u64) -> SelectionTrack {
        SelectionTrack { track_id: id, context: row.context(), established_at: row.acquired_at, last_evidence_at: row.acquired_at,
            signature: row.fields["target_identity"].value.as_str().unwrap().into(), portrait: vec![3; 144],
            selection_revision: None, continuity: "confirmed".into(), reason: "continuous_evidence".into() }
    }

    #[test]
    fn one_scan_per_track_then_suppressed_and_results_need_the_pending_request() {
        let mut toggle = SelectedScanToggle::new(4000.0, true).unwrap();
        let row = snapshot(1, 10.0, &[]);
        assert_eq!(toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.0).unwrap().reason, "selected_scan_toggle_off");
        toggle.start().unwrap();
        let first = toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.1).unwrap();
        assert_eq!((first.action.as_str(), first.reason.as_str(), first.request_id.as_deref()),
                   ("scan", "one_scan_for_selected_unknown_state", Some("selected-scan-1-1")));
        let pending = toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.2).unwrap();
        assert_eq!(pending.reason, "scanner_action_pending_cleanup");
        assert_eq!(toggle.restart().unwrap_err().message, "scan_action_still_pending_cleanup");
        assert!(toggle.record_result(Some("other"), true, true).is_err());
        toggle.record_result(Some("selected-scan-1-1"), true, true).unwrap();
        let status = Value::Object(toggle.status());
        assert_eq!(status["last_result"]["scan_effect_verified"], json!(false));
        assert_eq!((status["attempts"].clone(), status["delivered"].clone()), (json!(1), json!(1)));
        let again = toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.3).unwrap();
        assert_eq!(again.reason, "selected_track_already_attempted_or_image_scanned");
    }

    #[test]
    fn stopped_toggle_waits_for_a_still_full_hull_ship_in_range() {
        for (values, reason) in [(vec![("speed", json!(5))], "stationary_ship_required"),
                                 (vec![("hull_current", json!(4000))], "full_hull_required"),
                                 (vec![("distance", json!(4300))], "selected_target_outside_scanner_range"),
                                 (vec![("distance", json!(-1))], "invalid_numeric_distance"),
                                 (vec![("hull_current", json!(6000))], "invalid_selected_ship_or_range_values")] {
            let mut toggle = SelectedScanToggle::new(4000.0, true).unwrap();
            toggle.start().unwrap();
            let row = snapshot(1, 10.0, &values);
            assert_eq!(toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.0).unwrap().reason, reason);
        }
        let mut flying = SelectedScanToggle::new(4000.0, false).unwrap();
        flying.start().unwrap();
        let row = snapshot(1, 10.0, &[("speed", json!(5)), ("hull_current", json!(4000))]);
        assert_eq!(flying.evaluate(Some(&row), Some(&track(&row, 1)), "unscanned", 10.0).unwrap().reason,
                   "one_scan_for_image_reviewed_unscanned_state");
    }

    #[test]
    fn gaps_and_unproven_tracks_block_until_an_observed_change() {
        let mut toggle = SelectedScanToggle::new(4000.0, true).unwrap();
        toggle.start().unwrap();
        let row = snapshot(1, 10.0, &[]);
        assert_eq!(toggle.evaluate(None, None, "unknown", 10.0).unwrap().reason, "fresh_healthy_image_required");
        assert_eq!(toggle.evaluate(Some(&row), None, "unknown", 10.0).unwrap().reason, "fresh_confirmed_local_selection_track_required");
        assert_eq!(toggle.evaluate(Some(&row), Some(&track(&row, 1)), "unknown", 10.0).unwrap().reason,
                   "continuity_gap_restart_or_observed_target_change_required");
        let lost = snapshot(2, 10.5, &[("asteroid_selected", json!(false))]);
        assert_eq!(toggle.evaluate(Some(&lost), None, "unknown", 10.5).unwrap().reason, "observed_selected_target_loss");
        assert!(toggle.status()["continuity_blocker"].is_null());
        let other = snapshot(3, 11.0, &[("target_identity", json!("asteroid:hp:4100"))]);
        assert_eq!(toggle.evaluate(Some(&other), Some(&track(&other, 2)), "scanned", 11.0).unwrap().reason,
                   "selected_marker_image_known_scanned");
        let same = snapshot(4, 12.0, &[("target_identity", json!("asteroid:hp:4100"))]);
        assert_eq!(toggle.evaluate(Some(&same), Some(&track(&same, 3)), "unknown", 12.0).unwrap().reason,
                   "new_track_without_observed_target_change_restart_required");
        assert_eq!(toggle.status()["continuity_blocker"],
                   json!("new_track_without_observed_target_change_restart_required"));
        let lost = snapshot(5, 12.5, &[("asteroid_selected", json!(false))]);
        assert!(toggle.evaluate(Some(&lost), None, "maybe", 12.5).is_err());
        assert!(toggle.evaluate(Some(&lost), None, "unknown", f64::NAN).is_err());
        let mut moved = lost.clone();
        moved.session_epoch = 2;
        assert_eq!(toggle.evaluate(Some(&moved), None, "unknown", 12.5).unwrap().reason, "capture_context_changed_restart_required");
        assert!(SelectedScanToggle::new(0.0, true).is_err());
    }
}
