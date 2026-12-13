//! test_npc_fight.KeyDispatcher: injects every permitted record; optionally fails like a
//! lost-focus guard. Clicks are listed as "click" in `keys` and handed to `on_click(point)`.
#![allow(dead_code)]

use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::native_input::DeliveryRecord;
use bsgo::ship::Dispatcher;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub type Button = ((i64, i64), String);
pub type OnClick = Arc<dyn Fn((i64, i64)) + Send + Sync>;

pub struct KeyDispatcher {
    backend: Arc<RecordingInputBackend>,
    fail_on: Option<String>,
    on_click: Option<OnClick>,
    stop: Arc<AtomicBool>,
    rows: Arc<Mutex<Vec<DeliveryRecord>>>,
    held: Arc<Mutex<BTreeSet<String>>>,
    /// Keys pressed down and delivered, and "click" for each click, in order.
    pub keys: Arc<Mutex<Vec<String>>>,
    pub buttons: Arc<Mutex<Vec<Button>>>,
    error: Arc<Mutex<Option<String>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl KeyDispatcher {
    pub fn new(backend: Arc<RecordingInputBackend>, fail_on: Option<&str>, on_click: Option<OnClick>) -> Arc<Self> {
        Arc::new(KeyDispatcher { backend, fail_on: fail_on.map(str::to_string), on_click, stop: Arc::default(), rows: Arc::default(),
                                 held: Arc::default(), keys: Arc::default(), buttons: Arc::default(), error: Arc::default(),
                                 thread: Mutex::new(None) })
    }

    pub fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl Dispatcher for KeyDispatcher {
    fn start(&self) -> Result<(), Exception> {
        let (backend, stop, rows, held, keys, buttons, error) = (self.backend.clone(), self.stop.clone(), self.rows.clone(),
            self.held.clone(), self.keys.clone(), self.buttons.clone(), self.error.clone());
        let (fail_on, on_click) = (self.fail_on.clone(), self.on_click.clone());
        *self.thread.lock().unwrap() = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok(Some(record)) = backend.get_action(Some(0.01)) else { continue };
                let key = record.key.clone().unwrap_or_default();
                let outcome = if record.kind == "key_down" && fail_on.as_deref() == Some(key.as_str()) {
                    *error.lock().unwrap() = Some("Target window is not foreground".into());
                    "skipped_shutdown"
                } else {
                    let permitted = (record.kind == "key_up" && held.lock().unwrap().contains(&key)) || backend.delivery_allowed(&record);
                    if permitted && record.kind == "mouse_click" {
                        keys.lock().unwrap().push("click".into());
                        let point = (record.x.unwrap_or_default(), record.y.unwrap_or_default());
                        buttons.lock().unwrap().push((point, record.button.clone().unwrap_or_default()));
                        if let Some(on_click) = &on_click {
                            on_click(point);
                        }
                    } else if permitted && record.kind == "key_down" {
                        held.lock().unwrap().insert(key.clone());
                        keys.lock().unwrap().push(key.clone());
                    } else if permitted {
                        held.lock().unwrap().remove(&key);
                    }
                    if permitted { "injected" } else { "skipped_dependency" }
                };
                rows.lock().unwrap().push(DeliveryRecord { request_sequence: Some(record.sequence), at: bsgo::clock::monotonic(),
                    kind: record.kind.clone(), outcome: outcome.into(), requested_count: 1,
                    inserted_count: (outcome == "injected") as i64, extra_info: 0, reason: String::new(), error_code: 0,
                    evidence: String::new() });
                backend.report_delivery(&record, outcome);
            }
        }));
        Ok(())
    }

    fn stop(&self, timeout: f64) -> Result<bool, Exception> {
        self.stop.store(true, Ordering::SeqCst);
        self.backend.cancel("fixture_stop");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout);
        let thread = self.thread.lock().unwrap().take();
        if let Some(thread) = thread {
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
