//! Local selection continuity hypotheses, never persistent world identities (`tracking.py`).

use crate::events::current_field;
use crate::state::{ObservationContext, Snapshot};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct SelectionTrack {
    pub track_id: u64,
    pub context: ObservationContext,
    pub established_at: f64,
    pub last_evidence_at: f64,
    pub signature: String,
    pub portrait: Vec<i64>,
    pub selection_revision: Option<i64>,
    /// "confirmed", "uncertain" or "lost".
    pub continuity: String,
    pub reason: String,
}

impl SelectionTrack {
    pub fn plain(&self) -> Value {
        serde_json::json!({"track_id": self.track_id, "context": self.context.plain(), "established_at": crate::pyjson::float(self.established_at),
            "last_evidence_at": crate::pyjson::float(self.last_evidence_at), "signature": self.signature, "portrait": self.portrait,
            "selection_revision": self.selection_revision, "continuity": self.continuity, "reason": self.reason})
    }
}

/// `type(v) is int`.
pub fn int(value: &Value) -> Option<i64> {
    if value.is_i64() || value.is_u64() { value.as_i64() } else { None }
}

/// A 144-cell portrait of ints 0..7, as the HUD reader publishes it.
pub fn portrait(value: &Value) -> Option<Vec<i64>> {
    let cells = value.as_array()?;
    let cells: Vec<i64> = cells.iter().map(|v| int(v).filter(|v| (0..=7).contains(v))).collect::<Option<_>>()?;
    (cells.len() == 144).then_some(cells)
}

/// Mean absolute difference of two portraits (over the shorter, divided by 144).
pub fn portrait_difference(a: &[i64], b: &[i64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<i64>() as f64 / 144.0
}

pub struct SelectionTracker {
    pub max_age: f64,
    pub track: Option<SelectionTrack>,
    next_id: u64,
    sequence: i64,
}

impl Default for SelectionTracker {
    fn default() -> Self {
        Self::new(2.0)
    }
}

impl SelectionTracker {
    pub fn new(max_age: f64) -> Self {
        SelectionTracker { max_age, track: None, next_id: 0, sequence: -1 }
    }

    pub fn invalidate(&mut self, reason: &str) {
        if let Some(track) = &mut self.track {
            track.continuity = "lost".into();
            track.reason = reason.into();
        }
    }

    fn uncertain(&mut self, reason: &str) {
        if let Some(track) = &mut self.track {
            track.continuity = "uncertain".into();
            track.reason = reason.into();
        }
    }

    /// Advance on one snapshot; `control_events` (the first one's text is the reason) break
    /// continuity explicitly.
    pub fn update(&mut self, snapshot: &Snapshot, now: f64, control_events: &[String]) -> Option<SelectionTrack> {
        if let Some(first) = control_events.first() {
            self.invalidate(first);
        }
        let field = |name: &str, max_age: f64| current_field(Some(snapshot), name, now, max_age).cloned();
        let evidence = (|| -> Result<(String, Vec<i64>, Option<i64>), String> {
            if field("asteroid_selected", self.max_age)? != Value::Bool(true) {
                return Err("selection_lost".into());
            }
            let signature = field("target_identity", self.max_age)?;
            let portrait_value = field("target_portrait", self.max_age)?;
            let (Some(signature), Some(cells)) = (signature.as_str().filter(|s| !s.is_empty()), portrait(&portrait_value)) else {
                return Err("invalid_signature".into());
            };
            let revision = if snapshot.fields.contains_key("selection_revision") {
                let value = field("selection_revision", 2.0)?;
                if value.is_null() { None } else {
                    Some(int(&value).filter(|r| *r >= 0).ok_or("invalid_selection_revision")?)
                }
            } else {
                None
            };
            Ok((signature.to_string(), cells, revision))
        })();
        let (signature, cells, revision) = match evidence {
            Ok(found) => found,
            Err(reason) if reason == "selection_lost" => {
                self.invalidate("selection_lost");
                return self.track.clone();
            }
            Err(reason) => {
                self.uncertain(&reason);
                return self.track.clone();
            }
        };
        let context = snapshot.context();
        let same = self.track.as_ref().is_some_and(|previous| previous.continuity == "confirmed"
            && previous.context == context && previous.signature == signature
            && previous.selection_revision == revision
            && 0.0 <= snapshot.acquired_at - previous.last_evidence_at
            && snapshot.acquired_at - previous.last_evidence_at <= self.max_age
            && portrait_difference(&previous.portrait, &cells) <= 0.75);
        if same {
            self.track.as_mut().unwrap().last_evidence_at = snapshot.acquired_at;
        } else if snapshot.sequence as i64 != self.sequence || !control_events.is_empty() {
            self.next_id += 1;
            self.track = Some(SelectionTrack {
                track_id: self.next_id, context, established_at: snapshot.acquired_at, last_evidence_at: snapshot.acquired_at,
                signature, portrait: cells, selection_revision: revision,
                continuity: "confirmed".into(), reason: "continuous_evidence".into(),
            });
        }
        // Once continuity is invalidated, the same old frame cannot reacquire it.
        self.sequence = snapshot.sequence as i64;
        self.track.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::state::FieldValue;
    use indexmap::IndexMap;
    use serde_json::json;

    pub(crate) fn snapshot(sequence: u64, at: f64, fields: &[(&str, Value)]) -> Snapshot {
        let fields: IndexMap<String, FieldValue> = fields.iter().map(|(k, v)| (k.to_string(), FieldValue::new(v.clone(), at).unwrap())).collect();
        Snapshot::new(sequence, 1, sequence, at, at, "original", (2560, 1440), fields)
    }

    pub(crate) fn selected(sequence: u64, at: f64, identity: &str, cell: i64) -> Snapshot {
        snapshot(sequence, at, &[("asteroid_selected", json!(true)), ("target_identity", json!(identity)),
                                 ("target_portrait", json!(vec![cell; 144])), ("selection_revision", json!(3))])
    }

    #[test]
    fn continuity_holds_on_the_same_evidence_and_breaks_on_change() {
        let mut tracker = SelectionTracker::default();
        let first = tracker.update(&selected(1, 10.0, "asteroid:a", 2), 10.0, &[]).unwrap();
        assert_eq!((first.track_id, first.continuity.as_str()), (1, "confirmed"));
        let same = tracker.update(&selected(2, 11.0, "asteroid:a", 2), 11.0, &[]).unwrap();
        assert_eq!((same.track_id, same.last_evidence_at, same.established_at), (1, 11.0, 10.0));
        let other = tracker.update(&selected(3, 12.0, "asteroid:b", 2), 12.0, &[]).unwrap();
        assert_eq!(other.track_id, 2, "a new signature is a new track");
        let portrait = tracker.update(&selected(4, 12.5, "asteroid:b", 3), 12.5, &[]).unwrap();
        assert_eq!(portrait.track_id, 3, "a portrait off by more than .75 is a new track");
        let lost = tracker.update(&snapshot(5, 13.0, &[("asteroid_selected", json!(false))]), 13.0, &[]).unwrap();
        assert_eq!((lost.continuity.as_str(), lost.reason.as_str()), ("lost", "selection_lost"));
        let bad = tracker.update(&snapshot(6, 13.5, &[("asteroid_selected", json!(true)), ("target_identity", json!("x")),
                                                       ("target_portrait", json!([1, 2]))]), 13.5, &[]).unwrap();
        assert_eq!((bad.continuity.as_str(), bad.reason.as_str()), ("uncertain", "invalid_signature"));
        let again = tracker.update(&selected(7, 14.0, "asteroid:b", 3), 14.0, &["explicit_reselection".to_string()]).unwrap();
        assert_eq!((again.track_id, again.continuity.as_str()), (4, "confirmed"));
        tracker.invalidate("explicit_reselection");
        let replayed = tracker.update(&selected(7, 14.0, "asteroid:b", 3), 14.0, &[]).unwrap();
        assert_eq!(replayed.continuity, "lost", "the same old frame cannot reacquire it");
        let stale = tracker.update(&selected(8, 14.0, "asteroid:b", 3), 20.0, &[]).unwrap();
        assert_eq!((stale.continuity.as_str(), stale.reason.as_str()), ("uncertain", "observation_unavailable"));
    }
}
