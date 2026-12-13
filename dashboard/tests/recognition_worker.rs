//! RecognitionWorker behaviour from test_recognition.py: progress without consumers, fault
//! snapshots that never republish values, bounded join, and cooperative stop.

use bsgo::recognition::{RecognitionResult, RecognitionWorker, Recognizer, Source};
use bsgo::replay::FrameSample;
use bsgo::state::{FieldValue, Snapshot, SnapshotStore};
use bsgo::sync::Event;
use indexmap::IndexMap;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

struct ListSource {
    count: u64,
    interval: f64,
    fail: bool,
    index: u64,
}

impl ListSource {
    fn new(count: u64) -> Self {
        ListSource { count, interval: 0.005, fail: false, index: 0 }
    }
}

impl Source for ListSource {
    type Item = FrameSample;

    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<FrameSample>, String> {
        if self.fail {
            return Err("OSError: injected source failure".into());
        }
        if self.index >= self.count || stop_event.wait(Some(self.interval)) {
            return Ok(None);
        }
        self.index += 1;
        Ok(Some(FrameSample { path: PathBuf::from("unused.png"), acquisition_sequence: self.index, session_epoch: 1,
                              layout: "original".into(), acquired_at: bsgo::clock::monotonic(),
                              source_id: String::new(), window_id: String::new() }))
    }
}

fn read_sample(sample: &FrameSample) -> Result<RecognitionResult, String> {
    let mut fields = IndexMap::new();
    fields.insert("speed".to_string(), FieldValue::new(json!(sample.acquisition_sequence), sample.acquired_at).unwrap());
    Ok(RecognitionResult { frame_size: (2560, 1440), fields, healthy: true, reason: None })
}

fn store() -> Arc<SnapshotStore> {
    Arc::new(SnapshotStore::new(256).unwrap())
}

fn worker(source: ListSource, recognizer: Recognizer<FrameSample>, store: &Arc<SnapshotStore>) -> RecognitionWorker<ListSource> {
    RecognitionWorker::new(source, recognizer, store.clone(), None, None)
}

#[test]
fn delayed_consumer_does_not_block_snapshot_progress() {
    let store = store();
    let mut worker = worker(ListSource::new(20), Box::new(read_sample), &store);
    worker.start().unwrap();
    let first = store.wait_for_sequence(0, 1.0).unwrap().expect("a first snapshot");
    assert!(worker.join(2.0).unwrap());
    let latest = store.latest().unwrap();
    assert_eq!(latest.sequence, 20);
    assert!(latest.sequence > first.sequence);
    assert_eq!(first.fields["speed"].value, json!(first.acquisition_sequence));
    assert_eq!(worker.error(), None);
    assert!(worker.source_exhausted());
    assert_eq!(worker.end_reason().as_deref(), Some("source_exhausted"));
    assert!(worker.start().is_err(), "a worker starts once");
}

#[test]
fn publishing_does_not_refresh_observation_timestamp() {
    let store = store();
    let recognizer: Recognizer<FrameSample> = Box::new(|_| {
        let mut fields = IndexMap::new();
        fields.insert("speed".to_string(), FieldValue::new(json!(0), 1.0).unwrap());
        Ok(RecognitionResult { frame_size: (1, 1), fields, healthy: true, reason: None })
    });
    let mut worker = RecognitionWorker::new(ListSource::new(1), recognizer, store.clone(), Some(Arc::new(|| 900.0)), None);
    worker.start().unwrap();
    assert!(worker.join(2.0).unwrap());
    assert_eq!(store.latest().unwrap().published_at, 900.0);
    assert_eq!(store.latest().unwrap().fields["speed"].observed_at, 1.0);
}

#[test]
fn source_failure_publishes_unhealthy_unknowns() {
    let store = store();
    let mut fields = IndexMap::new();
    fields.insert("sample".to_string(), FieldValue::new(json!(10), 1.0).unwrap());
    store.publish(Snapshot::new(1, 1, 1, 1.0, 2.0, "original", (2560, 1440), fields), Vec::new()).unwrap();
    let mut worker = worker(ListSource { fail: true, ..ListSource::new(6) }, Box::new(read_sample), &store);
    worker.start().unwrap();
    assert!(worker.join(2.0).unwrap());
    let state = store.latest().unwrap();
    assert_eq!(state.sequence, 2);
    assert!(!state.healthy);
    assert!(state.reason.as_deref().unwrap().contains("source_failure"));
    assert!(state.fields.contains_key("sample") && state.fields.contains_key("hull_max"));
    assert!(state.fields.values().all(|f| !f.valid && f.value.is_null()));
}

#[test]
fn recognizer_failure_does_not_republish_previous_values() {
    let store = store();
    let recognizer: Recognizer<FrameSample> = Box::new(|sample| {
        if sample.acquisition_sequence == 2 {
            return Err("RuntimeError: injected recognizer failure".into());
        }
        read_sample(sample)
    });
    let mut worker = worker(ListSource::new(4), recognizer, &store);
    worker.start().unwrap();
    assert!(worker.join(2.0).unwrap());
    assert_eq!(worker.processed(), 1);
    assert_eq!(store.latest().unwrap().acquisition_sequence, 2);
    assert!(!store.latest().unwrap().fields["speed"].valid);
    assert!(worker.error().unwrap().contains("recognizer_failure"));
}

#[test]
fn a_panicking_recognizer_is_a_recognizer_failure() {
    let store = store();
    let mut worker = worker(ListSource::new(2), Box::new(|_| panic!("broken reader")), &store);
    worker.start().unwrap();
    assert!(worker.join(2.0).unwrap());
    assert_eq!(worker.error().as_deref(), Some("recognizer_failure: broken reader"));
    assert_eq!(worker.end_reason().as_deref(), Some("recognizer_failure"));
    assert!(!store.latest().unwrap().healthy);
}

#[test]
fn bounded_join_exposes_blocked_recognizer() {
    let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (inside, gate) = (entered.clone(), release.clone());
    let recognizer: Recognizer<FrameSample> = Box::new(move |sample| {
        inside.set();
        gate.wait(Some(2.0));
        read_sample(sample)
    });
    let mut worker = worker(ListSource::new(1), recognizer, &store());
    worker.start().unwrap();
    assert!(entered.wait(Some(1.0)));
    worker.stop();
    assert!(!worker.join(0.001).unwrap());
    release.set();
    assert!(worker.join(1.0).unwrap());
    assert_eq!(worker.processed(), 0);
    assert_eq!(worker.end_reason().as_deref(), Some("cancelled"));
    assert!(worker.join(-1.0).is_err());
}

#[test]
fn stop_interrupts_a_long_source_wait() {
    let store = store();
    let mut worker = worker(ListSource { interval: 30.0, ..ListSource::new(2) }, Box::new(read_sample), &store);
    worker.start().unwrap();
    worker.stop();
    assert!(worker.join(0.5).unwrap());
    assert_eq!(worker.end_reason().as_deref(), Some("cancelled"));
}
