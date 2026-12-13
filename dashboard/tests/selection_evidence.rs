//! SelectionEvidenceRecognizer, the dashboard session's selection layer: the native
//! resource pipeline of test_selected_scan_resources (with easy_launcher's marker reader)
//! and the scanner-ratio case of test_stationary_scan.

use bsgo::easy_launcher::marker_reader;
use bsgo::fixtures;
use bsgo::manual_assist::target_reading;
use bsgo::manual_assist_session::{MarkerReader, SelectionEvidenceRecognizer};
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::recognition::RecognitionResult;
use bsgo::selected_scan_vision::classify_selected_marker;
use bsgo::state::{FieldValue, Snapshot};
use bsgo::stationary_scan::{scanner_target_values, stationary_scan_values};
use indexmap::IndexMap;
use image::RgbImage;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[path = "support/snapshots.rs"]
mod snapshots;
use snapshots::Shot;

fn frame(image: &RgbImage, at: f64) -> Arc<NativeFrame> {
    Arc::new(NativeFrame::new(1, 1, "native", at, image.width(), image.height(), image.as_raw().clone(),
                              WindowGeometry::new(17, 42, "fixture", (image.width() as i32, image.height() as i32), (0, 0)))
        .unwrap())
}

#[test]
fn reviewed_native_resources_and_world_label_pipeline() {
    for (folder, number, expected) in [("selected_scan_markers", 36, "Water"), ("selected_scan_markers", 37, "Water"),
                                       ("selected_scan_markers", 38, "Titanium"), ("selected_scan_resources", 19, "Tylium"),
                                       ("selected_scan_resources", 25, "empty")] {
        let root = format!("tools/offline-bot/tests/fixtures/{folder}/scan{number}");
        let texture = fixtures::image(&format!("{root}-scanned.png"));
        let reading = classify_selected_marker(&texture, (0, 0, texture.width() as i64, texture.height() as i64), true, false);
        assert_eq!(reading.resource, Some(expected), "{number}");
        let fragment = fixtures::image(&format!("{root}-scanned-marker.png"));
        let mut image = RgbImage::new(2560, 1440);
        image::imageops::replace(&mut image, &fragment, 600, 300);
        let at = bsgo::clock::monotonic();
        let sample = frame(&image, at);
        let fields: Arc<Mutex<IndexMap<String, FieldValue>>> =
            Arc::new(Mutex::new(Shot { at: Some(at), ..Shot::default() }.snapshot().fields));
        let base = {
            let fields = fields.clone();
            Box::new(move |_: &Arc<NativeFrame>| Ok(RecognitionResult {
                frame_size: (2560, 1440), fields: fields.lock().unwrap().clone(), healthy: true, reason: None }))
        };
        let reader = SelectionEvidenceRecognizer::new(base, Some(Arc::new(marker_reader) as MarkerReader));
        let result = reader.recognize(&sample).unwrap();
        let resource = &result.fields["selected_scan_resource"];
        assert_eq!(resource.value, json!(expected), "{number}");
        assert_eq!(resource.observed_at, at);
        assert!(resource.valid);
        // Losing the selected asteroid clears the resource immediately.
        fields.lock().unwrap().insert("asteroid_selected".into(), FieldValue::new(json!(false), at).unwrap());
        assert!(reader.recognize(&sample).unwrap().fields["selected_scan_resource"].value.is_null());
        fields.lock().unwrap().insert("asteroid_selected".into(), FieldValue::new(json!(true), at - 1.).unwrap());
        assert!(reader.recognize(&sample).unwrap().fields["selected_scan_resource"].value.is_null());
    }
}

/// test_stationary_scan.scan_snapshot
fn scan_snapshot() -> Snapshot {
    let mut row = Shot::default().snapshot();
    let at = row.acquired_at;
    for name in ["speed", "hull_current", "hull_max"] {
        row.fields.insert(name.into(), FieldValue::invalid(at, Some("translucent_native_text")).unwrap());
    }
    row.fields.insert("stationary_scan_evidence".into(), FieldValue::new(json!({
        "profile": "native-stationary-scanner-v1", "input_scope": "scanner_only", "frame_size": [2560, 1440],
        "stationary_verified": true, "full_hull_verified": true, "speed": 0.0, "hull_current": 5005, "hull_max": 5005}), at).unwrap());
    row.frame_size = (2560, 1440);
    row
}

fn with_evidence(row: &Snapshot, extra: serde_json::Value) -> FieldValue {
    let mut evidence = row.fields["stationary_scan_evidence"].value.as_object().unwrap().clone();
    evidence.extend(extra.as_object().unwrap().clone());
    FieldValue::new(serde_json::Value::Object(evidence), row.acquired_at).unwrap()
}

#[test]
fn scanner_target_ratio_stays_local_to_scanning_and_selection_track() {
    let mut row = scan_snapshot();
    let at = row.acquired_at;
    for name in ["target_identity", "target_max_hp"] {
        row.fields.insert(name.into(), FieldValue::invalid(at, Some("translucent_target_ratio")).unwrap());
    }
    let evidence = with_evidence(&row, json!({"target_ratio_verified": true, "target_current_hp": 3900,
                                              "target_max_hp": 3900, "target_identity": "asteroid:hp:3900"}));
    row.fields.insert("stationary_scan_evidence".into(), evidence);
    assert_eq!(target_reading(Some(&row), at, true, true, true).unwrap()["target_max_hp"], 3900);
    assert!(target_reading(Some(&row), at, true, true, false).is_err());
    let image = RgbImage::new(2560, 1440);
    let sample = frame(&image, at);
    let seen = row.clone();
    let reader = SelectionEvidenceRecognizer::new(Box::new(move |_: &Arc<NativeFrame>| Ok(RecognitionResult {
        frame_size: seen.frame_size, fields: seen.fields.clone(), healthy: true, reason: None })), None);
    let result = reader.recognize(&sample).unwrap();
    assert!(result.fields["selection_track_id"].valid);
    assert!(!result.fields["target_max_hp"].valid);
    // Human flight can retain passive selection; it never authorizes Z.
    let mut flying = row.clone();
    flying.fields.insert("stationary_scan_evidence".into(),
                         with_evidence(&row, json!({"speed": 4.0, "stationary_verified": false})));
    assert!(scanner_target_values(Some(&flying), at).is_some());
    assert!(stationary_scan_values(Some(&flying), at).is_none());
    let mut other = row.clone();
    other.fields.insert("target_max_hp".into(), FieldValue::new(json!(4000), at).unwrap());
    assert!(stationary_scan_values(Some(&other), at).is_none());
    other.fields.insert("asteroid_selected".into(), FieldValue::new(json!(false), at).unwrap());
    assert!(stationary_scan_values(Some(&other), at).is_none());
}
