//! `tests/test_flying_scan.py`: the F11 scan aid while the player flies, one Z per selected asteroid.

#[path = "support/key_dispatcher.rs"]
mod key_dispatcher;
#[path = "support/snapshots.rs"]
mod snapshots;

use bsgo::flying_scan::*;
use bsgo::manual_assist::{SnapshotProvider, target_reading};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::{FieldValue, Snapshot};
use key_dispatcher::KeyDispatcher;
use serde_json::{Map, Value, json};
use snapshots::Shot;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A moving ship's view; the marker reads scanned once `scanned_after` has passed.
fn flying(scanned_after: Option<f64>, identity: Option<&str>, distance: Option<i64>) -> Snapshot {
    let now = bsgo::clock::monotonic();
    let mut shot = Shot { speed: json!(180), hull: json!(4000), sequence: (now * 1000.0) as u64, ..Shot::default() };
    if let Some(identity) = identity {
        shot.identity = identity.into();
    }
    if let Some(distance) = distance {
        shot.distance = json!(distance);
    }
    let mut snapshot = shot.snapshot();
    if scanned_after.is_some_and(|after| now > after) {
        let at = snapshot.acquired_at;
        snapshot.fields.insert("selected_marker_scan_state".into(), FieldValue::new(json!("scanned"), at).unwrap());
        snapshot.fields.insert("selected_scan_resource".into(), FieldValue::new(json!("Titanium"), at).unwrap());
    }
    snapshot
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_scan(observe: impl Fn() -> Snapshot + Send + Sync + 'static, result_seconds: Option<f64>) -> (Map<String, Value>, Vec<String>) {
    let directory = Scratch(std::env::temp_dir().join(format!("bsgo-flying-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&directory.0).unwrap();
    let pin = target_reading(Some(&flying(None, None, None)), bsgo::clock::monotonic(), false, false, true).unwrap();
    let dispatchers: Arc<Mutex<Vec<Arc<KeyDispatcher>>>> = Arc::default();
    let made = dispatchers.clone();
    let factory: DispatcherFactory = Arc::new(move |backend, _journal| {
        let dispatcher = KeyDispatcher::new(backend);
        made.lock().unwrap().push(dispatcher.clone());
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    let provider: SnapshotProvider = Arc::new(move || Ok(Some(Arc::new(observe()))));
    let mut options = FlyingScanOptions::new(provider, pin, "test", (2560, 1440), &directory.0.join("cancel"));
    options.scope = "synthetic".into();
    if let Some(seconds) = result_seconds {
        options.result_seconds = seconds;
    }
    let result = run_flying_scan(&directory.0.join("run"), &factory, options).unwrap();
    let keys = dispatchers.lock().unwrap()[0].keys();
    (result, keys)
}

#[test]
fn moving_ship_scans_its_selection_once_and_reads_the_colour() {
    let started = bsgo::clock::monotonic();
    let (result, keys) = run_scan(move || flying(Some(started + 0.3), None, Some(2500)), None);
    assert_eq!(keys, ["Z"]);
    assert_eq!((&result["reason"], &result["resource"]), (&json!("scan_color_observed"), &json!("Titanium")));
    assert_eq!(result["distance"], 2500);
    assert!(result["shutdown"].as_object().unwrap().values().all(|v| v == &json!(true)));
}

#[test]
fn another_asteroid_or_out_of_range_gets_no_z() {
    for (identity, distance) in [(Some("asteroid:hp:4100"), None), (None, Some(4300))] {
        let (result, keys) = run_scan(move || flying(None, identity, distance), None);
        assert_eq!(keys, Vec::<String>::new(), "{identity:?} {distance:?}");
        assert_eq!(result["scan_inputs_sent"], 0);
        assert_eq!(result["state"], "blocked");
        assert_eq!(result["reason"], "RuntimeError: selected_asteroid_changed_or_out_of_range");
    }
}

#[test]
fn no_colour_within_the_window_is_recorded_unverified() {
    let (result, keys) = run_scan(|| flying(None, None, None), Some(0.5));
    assert_eq!(keys, ["Z"]);
    assert_eq!(result["reason"], "scan_sent_result_unverified");
    assert_eq!(result["state"], "recorded");
    assert_eq!(result["scan_inputs_sent"], 1);
}
