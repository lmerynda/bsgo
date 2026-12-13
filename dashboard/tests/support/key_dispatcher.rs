//! test_npc_fight.KeyDispatcher: injects every permitted record, lists keys (clicks as "click")
//! and hands each delivered click to `on_click`. Never touches the desktop. Also support.snapshot
//! for the programs' tests.
#![allow(dead_code)]

use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::native_input::DeliveryRecord;
use bsgo::ship::Dispatcher;
use bsgo::state::{FieldValue, Snapshot};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub type OnClick = Arc<dyn Fn((i64, i64)) + Send + Sync>;
/// Delivered clicks: (point, button).
pub type Buttons = Arc<Mutex<Vec<((i64, i64), String)>>>;

pub struct KeyDispatcher {
    backend: Arc<RecordingInputBackend>,
    on_click: Option<OnClick>,
    stop: Arc<AtomicBool>,
    rows: Arc<Mutex<Vec<DeliveryRecord>>>,
    held: Arc<Mutex<BTreeSet<String>>>,
    pub keys: Arc<Mutex<Vec<String>>>,
    /// Every delivered click: (point, button).
    pub buttons: Buttons,
    /// A key whose key-down fails like a lost-focus guard: not delivered, and the error set.
    fail_on: Option<String>,
    error: Arc<Mutex<Option<String>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl KeyDispatcher {
    pub fn new(backend: Arc<RecordingInputBackend>, on_click: Option<OnClick>, keys: Arc<Mutex<Vec<String>>>) -> Arc<Self> {
        Self::failing(backend, on_click, keys, None)
    }

    pub fn failing(backend: Arc<RecordingInputBackend>, on_click: Option<OnClick>, keys: Arc<Mutex<Vec<String>>>,
                   fail_on: Option<&str>) -> Arc<Self> {
        Arc::new(KeyDispatcher { backend, on_click, stop: Arc::default(), rows: Arc::default(), held: Arc::default(), keys, buttons: Arc::default(),
                                 fail_on: fail_on.map(str::to_string), error: Arc::default(), thread: Mutex::new(None) })
    }

    pub fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl Dispatcher for KeyDispatcher {
    fn start(&self) -> Result<(), Exception> {
        let (backend, stop, rows, held, keys, on_click) = (self.backend.clone(), self.stop.clone(), self.rows.clone(),
            self.held.clone(), self.keys.clone(), self.on_click.clone());
        let (fail_on, error, buttons) = (self.fail_on.clone(), self.error.clone(), self.buttons.clone());
        *self.thread.lock().unwrap() = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok(Some(record)) = backend.get_action(Some(0.01)) else { continue };
                let key = record.key.clone().unwrap_or_default();
                let failed = record.kind == "key_down" && fail_on.as_deref() == Some(key.as_str());
                if failed {
                    *error.lock().unwrap() = Some("Target window is not foreground".into());
                }
                let permitted = !failed
                    && ((record.kind == "key_up" && held.lock().unwrap().contains(&key)) || backend.delivery_allowed(&record));
                let outcome = if failed { "skipped_shutdown" } else if permitted { "injected" } else { "skipped_dependency" };
                if permitted && record.kind == "mouse_click" {
                    keys.lock().unwrap().push("click".into());
                    let at = (record.x.unwrap_or_default(), record.y.unwrap_or_default());
                    buttons.lock().unwrap().push((at, record.button.clone().unwrap_or_else(|| "left".into())));
                    if let Some(on_click) = &on_click {
                        on_click((record.x.unwrap_or_default(), record.y.unwrap_or_default()));
                    }
                } else if permitted && record.kind == "key_down" {
                    held.lock().unwrap().insert(key.clone());
                    keys.lock().unwrap().push(key);
                } else if permitted {
                    held.lock().unwrap().remove(&key);
                }
                rows.lock().unwrap().push(DeliveryRecord { request_sequence: Some(record.sequence), at: bsgo::clock::monotonic(),
                    kind: record.kind.clone(), outcome: outcome.into(), requested_count: 1, inserted_count: permitted as i64,
                    extra_info: 0, reason: String::new(), error_code: 0, evidence: String::new() });
                backend.report_delivery(&record, outcome);
            }
        }));
        Ok(())
    }

    fn stop(&self, timeout: f64) -> Result<bool, Exception> {
        self.stop.store(true, Ordering::SeqCst);
        self.backend.cancel("fixture_stop");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout);
        if let Some(thread) = self.thread.lock().unwrap().take() {
            while !thread.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if !thread.is_finished() {
                return Ok(false);
            }
            let _ = thread.join();
        }
        Ok(self.held.lock().unwrap().is_empty())
    }

    fn deliveries(&self) -> Vec<DeliveryRecord> {
        self.rows.lock().unwrap().clone()
    }

    fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}

/// support.snapshot(hull=..., hull_max=...): a fresh selected-asteroid scene; None values read as unread.
pub fn snapshot(hull: Option<i64>, hull_max: Option<i64>) -> Snapshot {
    let at = bsgo::clock::monotonic();
    let values = [("speed", json!(0)), ("distance", json!(1000)), ("asteroid_selected", json!(true)),
        ("target_identity", json!("asteroid:hp:3900")), ("target_portrait", json!(vec![3; 144])), ("target_max_hp", json!(3900)),
        ("hull_current", json!(hull)), ("hull_max", json!(hull_max)), ("view_revision", json!(1)), ("selection_track_id", json!(1))];
    let fields: IndexMap<String, FieldValue> = values.into_iter().map(|(k, v): (&str, Value)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
    let mut row = Snapshot::new(1, 1, 1, at, at, "largehud-20261003", (4, 3), fields);
    row.window_id = "42:17".into();
    row
}

/// A scratch folder removed on drop.
pub struct Scratch(pub std::path::PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
