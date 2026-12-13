//! Replays parity/execution.py's scripted session: every status, guard answer and
//! history record of the Rust InputExecutor must match Python's.
//!
//! `Recording` is the slice of Python's RecordingInputBackend this script reaches
//! (sequence numbers, session/layout check, cancel, delivery gate), as a test double.

use bsgo::execution::{ActionIntent, ActionStatus, Guard, InputBackend, InputExecutor, InputRecord, Observer, synthetic_bindings};
use bsgo::state::{FieldValue, Snapshot, SnapshotStore};
use bsgo::tracking::SelectionTracker;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Inner {
    sequence: u64,
    canceled: bool,
    records: Vec<InputRecord>,
    guard: Option<Arc<dyn Fn(&InputRecord) -> bool + Send + Sync>>,
    observer: Option<Arc<dyn Fn(&InputRecord, &str) + Send + Sync>>,
}

#[derive(Default)]
struct Recording(Mutex<Inner>);

impl Recording {
    fn append(&self, kinds: &[&str], key: &str, metadata: Map<String, Value>, session: &str, layout: &str) -> Result<Vec<InputRecord>, String> {
        let mut inner = self.0.lock().unwrap();
        if inner.canceled {
            return Err("session canceled".into());
        }
        if session != "offline-session" || layout != "2560x1440" {
            return Err("session mismatch".into());
        }
        let mut out = Vec::new();
        for kind in kinds {
            inner.sequence += 1;
            out.push(InputRecord { sequence: inner.sequence, kind: kind.to_string(), key: Some(key.into()), metadata: metadata.clone() });
        }
        inner.records.extend(out.clone());
        Ok(out)
    }

    fn deliver(&self, sequence: u64, outcome: &str) -> (bool, InputRecord) {
        let (record, canceled, guard, observer) = {
            let inner = self.0.lock().unwrap();
            (inner.records.iter().find(|r| r.sequence == sequence).unwrap().clone(), inner.canceled, inner.guard.clone(), inner.observer.clone())
        };
        let allowed = !canceled && guard.is_none_or(|g| g(&record));
        if allowed && let Some(observer) = observer {
            observer(&record, outcome);
        }
        (allowed, record)
    }
}

impl InputBackend for Recording {
    fn session_id(&self) -> String {
        "offline-session".into()
    }
    fn layout_id(&self) -> String {
        "2560x1440".into()
    }
    fn canceled(&self) -> bool {
        self.0.lock().unwrap().canceled
    }
    fn set_delivery_contract(&self, guard: Guard, observer: Observer) -> Result<(), String> {
        let mut inner = self.0.lock().unwrap();
        if inner.guard.is_some() {
            return Err("input executor already owns this backend".into());
        }
        inner.guard = Some(Arc::from(guard));
        inner.observer = Some(Arc::from(observer));
        Ok(())
    }
    fn key_down(&self, key: &str, _reason: &str, metadata: Map<String, Value>, session: &str, layout: &str) -> Result<Vec<InputRecord>, String> {
        self.append(&["key_down"], key, metadata, session, layout)
    }
    fn press_key(&self, key: &str, _reason: &str, metadata: Map<String, Value>, session: &str, layout: &str) -> Result<Vec<InputRecord>, String> {
        self.append(&["key_down", "key_up"], key, metadata, session, layout)
    }
    fn cancel(&self, _reason: &str) {
        self.0.lock().unwrap().canceled = true;
    }
}

fn snapshot(sequence: u64, at: f64, speed: i64, identity: &str, owned: Option<bool>, window: &str) -> Snapshot {
    let mut fields = indexmap::IndexMap::new();
    for (name, value) in [("speed", json!(speed)), ("distance", json!(1500.5)), ("asteroid_selected", json!(true)),
                          ("target_identity", json!(identity)), ("target_portrait", json!(vec![2; 144])), ("selection_revision", json!(3))] {
        fields.insert(name.to_string(), FieldValue::new(value, at).unwrap());
    }
    if let Some(owned) = owned {
        fields.insert("owned".into(), FieldValue::new(json!(owned), at).unwrap());
    }
    let mut snapshot = Snapshot::new(sequence, 1, sequence, at, at, "original", (2560, 1440), fields);
    snapshot.window_id = window.into();
    snapshot
}

#[test]
fn the_executor_session_matches_python() {
    let path = format!("{}/tests/goldens/execution.json", env!("CARGO_MANIFEST_DIR"));
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let now = Arc::new(Mutex::new(10.0f64));
    let clock = { let now = now.clone(); move || *now.lock().unwrap() };
    let set = |t: f64| *now.lock().unwrap() = t;
    let store = Arc::new(SnapshotStore::new(256).unwrap());
    let tracker = Arc::new(Mutex::new(SelectionTracker::default()));
    let backend = Arc::new(Recording::default());
    let denied: Arc<Mutex<Option<String>>> = Arc::default();
    let permission = { let denied = denied.clone(); move |intent: &ActionIntent, _: &Snapshot, _: f64| {
        denied.lock().unwrap().clone().filter(|op| *op == intent.operation) } };
    let executor = InputExecutor::new(store.clone(), backend.clone(), tracker.clone(), Box::new(clock.clone()), Some(synthetic_bindings()),
                                      256, Some(Box::new(permission)), None, 1024, false).unwrap();
    let mut steps: Vec<Value> = Vec::new();
    let publish = |s: Snapshot| {
        tracker.lock().unwrap().update(&s, clock(), &[]);
        store.publish(s, Vec::new()).unwrap();
    };
    let intent = |id: &str, op: &str, track: Option<i64>, window: Option<(f64, f64)>, parameters: Value| {
        let (created, expires) = window.unwrap_or((clock(), clock() + 5.0));
        ActionIntent::new(id, 1, store.latest().unwrap().context(), track, op, created, expires, 0,
                          parameters.as_object().cloned().unwrap_or_default()).unwrap()
    };
    let submit = |steps: &mut Vec<Value>, label: &str, row: &ActionIntent| -> ActionStatus {
        let status = executor.submit(row);
        steps.push(json!({"step": label, "at": clock(), "status": status.plain()}));
        status
    };
    let deliver = |steps: &mut Vec<Value>, label: &str, sequence: u64, outcome: &str| {
        let (allowed, record) = backend.deliver(sequence, outcome);
        steps.push(json!({"step": label, "at": clock(), "allowed": allowed, "sequence": sequence, "kind": record.kind,
                          "key": record.key, "outcome": if allowed { json!(outcome) } else { Value::Null }}));
    };

    publish(snapshot(1, 10.0, 0, "asteroid:a", Some(true), "synthetic:1"));
    set(10.25);
    let approach = intent("1:approach", "maximum_throttle", None, None, json!({"minimum_distance": 1200}));
    let status = submit(&mut steps, "approach", &approach);
    deliver(&mut steps, "approach down", status.request_sequences[0], "injected");
    set(10.5);
    deliver(&mut steps, "approach up", status.request_sequences[1], "received");
    deliver(&mut steps, "approach down again", status.request_sequences[0], "injected");
    submit(&mut steps, "approach repeated", &approach);
    submit(&mut steps, "approach collision", &intent("1:approach", "idle_throttle", None, None, json!({})));
    submit(&mut steps, "bad prefix", &intent("2:idle", "idle_throttle", None, None, json!({})));
    submit(&mut steps, "too far", &intent("1:far", "maximum_throttle", None, None, json!({"minimum_distance": 2000})));
    submit(&mut steps, "expired", &intent("1:old", "idle_throttle", None, Some((1.0, 2.0)), json!({})));
    *denied.lock().unwrap() = Some("idle_throttle".into());
    submit(&mut steps, "permission", &intent("1:denied", "idle_throttle", None, None, json!({})));
    *denied.lock().unwrap() = None;
    let track = tracker.lock().unwrap().track.as_ref().unwrap().track_id as i64;
    let scan = submit(&mut steps, "scan on track", &intent("1:scan", "scan", Some(track), None, json!({})));
    set(10.75);
    publish(snapshot(2, 10.75, 0, "asteroid:b", Some(true), "synthetic:1"));
    deliver(&mut steps, "scan down after selection changed", scan.request_sequences[0], "injected");
    submit(&mut steps, "wrong track", &intent("1:scan2", "scan", Some(track + 5), None, json!({})));
    set(11.0);
    publish(snapshot(3, 11.0, 3, "asteroid:b", Some(true), "synthetic:1"));
    submit(&mut steps, "mining while moving", &intent("1:mine-moving", "start_mining", None, None, json!({})));
    submit(&mut steps, "scan while moving", &intent("1:scan-moving", "scan", None, None, json!({})));
    submit(&mut steps, "throttle while moving", &intent("1:go-moving", "maximum_throttle", None, None, json!({})));
    set(11.25);
    publish(snapshot(4, 11.25, 0, "asteroid:a", Some(false), "synthetic:1"));
    submit(&mut steps, "ownership lost", &intent("1:owned", "idle_throttle", None, None, json!({})));
    set(11.5);
    publish(snapshot(5, 11.5, 0, "asteroid:a", None, "hwnd:9"));
    submit(&mut steps, "legacy without owned", &intent("1:legacy", "idle_throttle", None, None, json!({})));
    submit(&mut steps, "synthetic key on a real window", &intent("1:scan-real", "scan", None, None, json!({})));
    submit(&mut steps, "missing binding", &intent("1:none", "fire", None, None, json!({})));
    set(11.75);
    publish(snapshot(6, 11.75, 0, "asteroid:a", Some(true), "synthetic:1"));
    let mine = submit(&mut steps, "mine", &intent("1:mine", "start_mining", None, None, json!({})));
    let hold = submit(&mut steps, "idle", &intent("1:idle", "idle_throttle", None, None, json!({})));
    deliver(&mut steps, "idle down dropped", hold.request_sequences[0], "dropped");
    set(12.0);
    executor.cancel("operator");
    steps.push(json!({"step": "cancel", "at": clock(), "statuses": executor.statuses().iter().map(ActionStatus::plain).collect::<Vec<_>>()}));
    submit(&mut steps, "after cancel", &intent("1:late", "idle_throttle", None, None, json!({})));
    steps.push(json!({"step": "new generation", "error": executor.new_generation().err()}));

    let expected = golden["steps"].as_array().unwrap();
    assert_eq!(steps.len(), expected.len());
    for (got, want) in steps.iter().zip(expected) {
        assert_eq!(got, want);
    }
    for (index, (got, want)) in executor.history().iter().zip(golden["history"].as_array().unwrap()).enumerate() {
        assert_eq!(got, want, "history {index}");
    }
    assert_eq!(executor.telemetry_stats(), golden["telemetry"]);
    assert_eq!(mine.plain(), golden["mine"]);
}
