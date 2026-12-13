//! Image-evidence catalog for a single stationary camera view (`scan_catalog.py`).
//!
//! Entries are local continuity hypotheses, not world identities. A caller must supply
//! observations from a validated detector or explicit review of the cited image. HP
//! signatures and input delivery reports are deliberately not identity evidence.
//!
//! Deviation: Python validates a `CandidateObservation` when it is built; here `validate`
//! does, and `ScanCatalog::observe` runs it on every row it is given.

use crate::state::ObservationContext;
use indexmap::IndexMap;

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateObservation {
    pub context: ObservationContext,
    pub view_revision: u64,
    pub acquisition_sequence: u64,
    pub acquired_at: f64,
    pub image_reference: String,
    pub box_: [i64; 4],
    pub visual_signature: String,
    pub distance: Option<f64>,
    /// "unknown", "unscanned" or "scanned".
    pub scan_state: String,
    pub resource: Option<String>,
    pub selected: bool,
    pub provenance: String,
}

impl CandidateObservation {
    /// Python's defaults: no distance, scan state "unknown", no resource, not selected,
    /// provenance "supervisor_image_review"; set those fields, then `validate`.
    pub fn new(context: ObservationContext, view_revision: u64, acquisition_sequence: u64, acquired_at: f64,
               image_reference: &str, box_: [i64; 4], visual_signature: &str) -> Self {
        CandidateObservation { context, view_revision, acquisition_sequence, acquired_at, image_reference: image_reference.into(),
                               box_, visual_signature: visual_signature.into(), distance: None, scan_state: "unknown".into(),
                               resource: None, selected: false, provenance: "supervisor_image_review".into() }
    }

    pub fn validate(self) -> Result<Self, String> {
        if self.acquisition_sequence < 1 || !self.acquired_at.is_finite()
            || self.image_reference.trim().is_empty() || self.visual_signature.trim().is_empty()
            || self.visual_signature.starts_with("asteroid:hp:")
            || !["supervisor_image_review", "validated_image_recognizer"].contains(&self.provenance.as_str())
            || !["unknown", "unscanned", "scanned"].contains(&self.scan_state.as_str()) {
            return Err("invalid_candidate_image_evidence".into());
        }
        let [left, top, right, bottom] = self.box_;
        let (width, height) = (self.context.frame_size.0 as i64, self.context.frame_size.1 as i64);
        if !(0 <= left && left < right && right <= width) || !(0 <= top && top < bottom && bottom <= height) {
            return Err("candidate_box_outside_frame".into());
        }
        if self.distance.is_some_and(|d| !d.is_finite() || d <= 0.0) {
            return Err("invalid_candidate_distance".into());
        }
        if let Some(resource) = &self.resource
            && (self.scan_state != "scanned" || !["Water", "Tylium", "Titanium", "empty"].contains(&resource.as_str())) {
            return Err("resource_requires_classified_scan_image".into());
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub candidate_id: String,
    pub observation: CandidateObservation,
    pub scan_state: String,
    pub resource: Option<String>,
    pub scan_image_reference: Option<String>,
}

impl CatalogEntry {
    /// The box centre, where a click goes.
    pub fn click(&self) -> (i64, i64) {
        let [left, top, right, bottom] = self.observation.box_;
        ((left + right).div_euclid(2), (top + bottom).div_euclid(2))
    }
}

/// Intersection over union of two boxes.
pub fn overlap(first: &[i64; 4], second: &[i64; 4]) -> f64 {
    let (left, top) = (first[0].max(second[0]), first[1].max(second[1]));
    let (right, bottom) = (first[2].min(second[2]), first[3].min(second[3]));
    let intersection = 0.max(right - left) * 0.max(bottom - top);
    let area = (first[2] - first[0]) * (first[3] - first[1]) + (second[2] - second[0]) * (second[3] - second[1]) - intersection;
    if area != 0 { intersection as f64 / area as f64 } else { 0.0 }
}

/// Fresh locations supplied by image review; no implicit discovery fallback. Increment
/// view_revision after camera or ship motion; a changed context clears the whole view.
pub struct ScanCatalog {
    pub max_age: f64,
    pub capacity: usize,
    pub context: Option<ObservationContext>,
    pub view_revision: Option<u64>,
    entries: IndexMap<String, CatalogEntry>,
    next_id: u64,
    last_acquisition: u64,
}

impl ScanCatalog {
    pub fn new(max_age: f64, capacity: usize) -> Result<Self, String> {
        if !max_age.is_finite() || !(0.0 < max_age && max_age <= 2.0) {
            return Err("max_age".into());
        }
        if capacity < 1 {
            return Err("capacity".into());
        }
        Ok(ScanCatalog { max_age, capacity, context: None, view_revision: None, entries: IndexMap::new(), next_id: 0, last_acquisition: 0 })
    }

    pub fn reset_view(&mut self, context: &ObservationContext, view_revision: u64) {
        if self.context.as_ref() != Some(context) || self.view_revision != Some(view_revision) {
            self.entries.clear();
            self.last_acquisition = 0;
            self.context = Some(context.clone());
            self.view_revision = Some(view_revision);
        }
    }

    pub fn entries(&mut self, now: f64) -> Result<Vec<CatalogEntry>, String> {
        if !now.is_finite() {
            return Err("now".into());
        }
        let max_age = self.max_age;
        self.entries.retain(|_, e| 0.0 <= now - e.observation.acquired_at && now - e.observation.acquired_at < max_age);
        Ok(self.entries.values().cloned().collect())
    }

    pub fn get(&mut self, candidate_id: &str, now: f64) -> Result<Option<CatalogEntry>, String> {
        Ok(self.entries(now)?.into_iter().find(|e| e.candidate_id == candidate_id))
    }

    /// Fold one image's candidates into the view; all of them must come from that one image.
    pub fn observe(&mut self, observations: &[CandidateObservation], now: f64) -> Result<Vec<CatalogEntry>, String> {
        let Some(first) = observations.first() else { return Ok(Vec::new()) };
        // Python checks each observation when it is built.
        for row in observations {
            row.clone().validate()?;
        }
        if observations.len() > self.capacity {
            return Err("candidate_batch_exceeds_capacity".into());
        }
        if observations.iter().any(|r| (&r.context, r.view_revision, r.acquisition_sequence, r.acquired_at, &r.image_reference)
            != (&first.context, first.view_revision, first.acquisition_sequence, first.acquired_at, &first.image_reference)) {
            return Err("candidate_batch_must_share_one_image".into());
        }
        if !now.is_finite() || !(0.0 <= now - first.acquired_at && now - first.acquired_at < self.max_age) {
            return Err("stale_candidate_image".into());
        }
        self.reset_view(&first.context, first.view_revision);
        if first.acquisition_sequence < self.last_acquisition {
            return Err("out_of_order_candidate_image".into());
        }
        // Validate conflicting same-image detections before modifying the catalog.
        for (index, row) in observations.iter().enumerate() {
            if observations[..index].iter().any(|other| overlap(&row.box_, &other.box_) >= 0.7 && row != other) {
                return Err("ambiguous_overlapping_candidates".into());
            }
        }
        let mut output = Vec::new();
        for row in observations {
            let matches: Vec<CatalogEntry> = self.entries(now)?.into_iter().filter(|e| e.observation.visual_signature == row.visual_signature
                && overlap(&e.observation.box_, &row.box_) >= 0.7
                && 0.0 <= row.acquired_at - e.observation.acquired_at && row.acquired_at - e.observation.acquired_at < self.max_age).collect();
            if matches.len() > 1 {
                return Err("ambiguous_candidate_continuity".into());
            }
            let mut entry = match matches.into_iter().next() {
                None => {
                    self.next_id += 1;
                    CatalogEntry { candidate_id: format!("view-candidate-{}", self.next_id), observation: row.clone(),
                                   scan_state: row.scan_state.clone(), resource: row.resource.clone(), scan_image_reference: None }
                }
                Some(previous) => {
                    // A repeated acquisition cannot relabel an old image as a new scan.
                    if row.acquisition_sequence == previous.observation.acquisition_sequence && *row != previous.observation {
                        return Err("conflicting_same_acquisition_evidence".into());
                    }
                    let mut entry = CatalogEntry { observation: row.clone(), ..previous };
                    if row.scan_state != "unknown" {
                        entry.scan_state = row.scan_state.clone();
                        entry.resource = row.resource.clone();
                    }
                    entry
                }
            };
            if row.scan_state == "scanned" {
                entry.scan_image_reference = Some(row.image_reference.clone());
            }
            self.entries.insert(entry.candidate_id.clone(), entry.clone());
            output.push(entry);
        }
        while self.entries.len() > self.capacity {
            // Python's min keeps the first of equally old entries.
            let oldest = self.entries.iter().reduce(|a, b| if b.1.observation.acquired_at < a.1.observation.acquired_at { b } else { a })
                .map(|(k, _)| k.clone()).unwrap();
            self.entries.shift_remove(&oldest);
        }
        self.last_acquisition = first.acquisition_sequence;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> ObservationContext {
        ObservationContext::new(1, "original", (2560, 1440), "synthetic:1", 0).unwrap()
    }

    fn candidate(sequence: u64, at: f64, box_: [i64; 4], signature: &str) -> CandidateObservation {
        CandidateObservation::new(context(), 0, sequence, at, &format!("frame-{sequence}.png"), box_, signature)
    }

    #[test]
    fn a_candidate_keeps_its_id_across_images_and_takes_a_scan_result() {
        let mut catalog = ScanCatalog::new(2.0, 256).unwrap();
        let first = catalog.observe(&[candidate(1, 10.0, [100, 100, 140, 140], "rock-a"), candidate(1, 10.0, [300, 300, 340, 340], "rock-b")], 10.0).unwrap();
        assert_eq!(first.iter().map(|e| e.candidate_id.as_str()).collect::<Vec<_>>(), ["view-candidate-1", "view-candidate-2"]);
        assert_eq!(first[0].click(), (120, 120));
        let mut scanned = candidate(2, 11.0, [102, 101, 142, 141], "rock-a");
        scanned.scan_state = "scanned".into();
        scanned.resource = Some("Water".into());
        let second = catalog.observe(&[scanned.validate().unwrap()], 11.0).unwrap();
        assert_eq!((second[0].candidate_id.as_str(), second[0].scan_state.as_str(), second[0].resource.as_deref()),
                   ("view-candidate-1", "scanned", Some("Water")));
        assert_eq!(second[0].scan_image_reference.as_deref(), Some("frame-2.png"));
        let later = catalog.observe(&[candidate(3, 11.5, [101, 100, 141, 140], "rock-a")], 11.5).unwrap();
        assert_eq!(later[0].scan_state, "scanned", "an unknown read keeps the scan");
        assert_eq!(catalog.entries(12.5).unwrap().len(), 1, "rock-b aged out");
        assert_eq!(catalog.observe(&[candidate(2, 12.0, [0, 0, 5, 5], "x")], 12.0).unwrap_err(), "out_of_order_candidate_image");
        assert_eq!(catalog.observe(&[candidate(4, 12.0, [0, 0, 10, 10], "x"), candidate(4, 12.0, [1, 0, 11, 10], "y")], 12.0).unwrap_err(),
                   "ambiguous_overlapping_candidates");
        assert_eq!(catalog.observe(&[candidate(4, 9.0, [0, 0, 10, 10], "x")], 12.0).unwrap_err(), "stale_candidate_image");
    }

    #[test]
    fn evidence_is_checked_at_the_boundary() {
        assert_eq!(candidate(1, 1.0, [0, 0, 2561, 5], "x").validate().unwrap_err(), "candidate_box_outside_frame");
        assert_eq!(candidate(1, 1.0, [0, 0, 5, 5], "asteroid:hp:1200").validate().unwrap_err(), "invalid_candidate_image_evidence");
        let mut row = candidate(1, 1.0, [0, 0, 5, 5], "x");
        row.resource = Some("Water".into());
        assert_eq!(row.validate().unwrap_err(), "resource_requires_classified_scan_image");
        let mut row = candidate(1, 1.0, [0, 0, 5, 5], "x");
        row.distance = Some(0.0);
        assert_eq!(row.validate().unwrap_err(), "invalid_candidate_distance");
        assert_eq!(overlap(&[0, 0, 10, 10], &[5, 0, 15, 10]), 50.0 / 150.0);
    }
}
