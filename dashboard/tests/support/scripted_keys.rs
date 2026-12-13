//! Probes/routines copy of test_npc_fight.KeyDispatcher (fail_on, buttons): injects every permitted record; optionally fails like a
//! lost-focus guard. Clicks are listed as "click" in `keys` and handed to `on_click(point)`.
//! Never touches the desktop.
#![allow(dead_code)]

use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::native_input::DeliveryRecord;
use bsgo::ship::Dispatcher;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub type OnClick = Arc<dyn Fn((i64, i64)) + Send + Sync>;

#[derive(Default)]
struct Seen {
    rows: Vec<DeliveryRecord>,
    keys: Vec<String>,
    held: BTreeSet<String>,
    buttons: Vec<((i64, i64), String)>,
    error: Option<String>,
}

pub struct KeyDispatcher {
    backend: Arc<RecordingInputBackend>,
    fail_on: Option<String>,
    on_click: Option<OnClick>,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Seen>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl KeyDispatcher {
    pub fn new(backend: Arc<RecordingInputBackend>) -> Arc<Self> {
        Self::with(backend, None, None)
    }

    pub fn with(backend: Arc<RecordingInputBackend>, fail_on: Option<&str>, on_click: Option<OnClick>) -> Arc<Self> {
        Arc::new(KeyDispatcher { backend, fail_on: fail_on.map(str::to_string), on_click, stop: Arc::default(),
                                 seen: Arc::default(), thread: Mutex::new(None) })
    }

    /// Keys pressed down and delivered, and "click" for each delivered click, in order.
    pub fn keys(&self) -> Vec<String> {
        self.seen.lock().unwrap().keys.clone()
    }

    pub fn buttons(&self) -> Vec<((i64, i64), String)> {
        self.seen.lock().unwrap().buttons.clone()
    }
}

impl Dispatcher for KeyDispatcher {
    fn start(&self) -> Result<(), Exception> {
        let (backend, stop, seen) = (self.backend.clone(), self.stop.clone(), self.seen.clone());
        let (fail_on, on_click) = (self.fail_on.clone(), self.on_click.clone());
        *self.thread.lock().unwrap() = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok(Some(record)) = backend.get_action(Some(0.01)) else { continue };
                let outcome = if record.kind == "key_down" && record.key.is_some() && record.key == fail_on {
                    seen.lock().unwrap().error = Some("Target window is not foreground".into());
                    "skipped_shutdown"
                } else {
                    let key = record.key.clone().unwrap_or_default();
                    let held = record.kind == "key_up" && seen.lock().unwrap().held.contains(&key);
                    let permitted = held || backend.delivery_allowed(&record);
                    if permitted && record.kind == "mouse_click" {
                        let point = (record.x.unwrap_or_default(), record.y.unwrap_or_default());
                        {
                            let mut seen = seen.lock().unwrap();
                            seen.keys.push("click".into());
                            seen.buttons.push((point, record.button.clone().unwrap_or_default()));
                        }
                        if let Some(on_click) = &on_click {
                            on_click(point);
                        }
                    } else if permitted && record.kind == "key_down" {
                        let mut seen = seen.lock().unwrap();
                        seen.held.insert(key.clone());
                        seen.keys.push(key);
                    } else if permitted {
                        seen.lock().unwrap().held.remove(&key);
                    }
                    if permitted { "injected" } else { "skipped_dependency" }
                };
                seen.lock().unwrap().rows.push(DeliveryRecord { request_sequence: Some(record.sequence), at: bsgo::clock::monotonic(),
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
        Ok(self.seen.lock().unwrap().held.is_empty())
    }

    fn deliveries(&self) -> Vec<DeliveryRecord> {
        self.seen.lock().unwrap().rows.clone()
    }

    fn error(&self) -> Option<String> {
        self.seen.lock().unwrap().error.clone()
    }
}
