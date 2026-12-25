//! support.FakeDispatcher: delivers what the backend's gate allows, records each outcome, never
//! touches the desktop.
#![allow(dead_code)]

use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::native_input::DeliveryRecord;
use bsgo::ship::Dispatcher;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub struct FakeDispatcher {
    backend: Arc<RecordingInputBackend>,
    pub ignore: bool,
    /// Touched after each delivered key-up (a scan's Z), as a stop would be.
    pub cancel_on_scan: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    deliveries: Arc<Mutex<Vec<DeliveryRecord>>>,
    held: Arc<Mutex<BTreeSet<String>>>,
    keys: Arc<Mutex<Vec<String>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    pub error: Mutex<Option<String>>,
    /// Seconds each input is held before it is delivered, as when Windows freezes.
    pub stall: Arc<Mutex<f64>>,
}

impl FakeDispatcher {
    pub fn new(backend: Arc<RecordingInputBackend>) -> Arc<Self> {
        Self::with(backend, false, None)
    }

    pub fn with(backend: Arc<RecordingInputBackend>, ignore: bool, cancel_on_scan: Option<PathBuf>) -> Arc<Self> {
        Arc::new(FakeDispatcher { backend, ignore, cancel_on_scan, stop: Arc::new(AtomicBool::new(false)),
            deliveries: Arc::default(), held: Arc::default(), keys: Arc::default(), thread: Mutex::new(None), error: Mutex::new(None),
            stall: Arc::default() })
    }

    /// Keys pressed down and delivered, in order.
    pub fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl Dispatcher for FakeDispatcher {
    fn start(&self) -> Result<(), Exception> {
        let (backend, stop, deliveries, held, keys) = (self.backend.clone(), self.stop.clone(), self.deliveries.clone(),
                                                       self.held.clone(), self.keys.clone());
        let stall = self.stall.clone();
        let (ignore, cancel_on_scan) = (self.ignore, self.cancel_on_scan.clone());
        *self.thread.lock().unwrap() = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok(Some(request)) = backend.get_action(Some(0.01)) else { continue };
                let held_for = *stall.lock().unwrap();
                std::thread::sleep(std::time::Duration::from_secs_f64(held_for));
                let key = request.key.clone().unwrap_or_default();
                let mut permitted = request.kind == "key_up" && held.lock().unwrap().contains(&key);
                permitted = permitted || backend.delivery_allowed(&request);
                permitted = permitted && !ignore;
                let outcome = if permitted { "injected" } else { "skipped_dependency" };
                if permitted && request.kind == "key_down" {
                    held.lock().unwrap().insert(key.clone());
                    keys.lock().unwrap().push(key.clone());
                } else if permitted && request.kind == "key_up" {
                    held.lock().unwrap().remove(&key);
                    if let Some(path) = &cancel_on_scan {
                        let _ = std::fs::write(path, "");
                    }
                }
                deliveries.lock().unwrap().push(DeliveryRecord { request_sequence: Some(request.sequence), at: bsgo::clock::monotonic(),
                    kind: request.kind.clone(), outcome: outcome.into(), requested_count: 1, inserted_count: permitted as i64,
                    extra_info: 0, reason: String::new(), error_code: 0, evidence: String::new() });
                backend.report_delivery(&request, outcome);
            }
        }));
        Ok(())
    }

    fn stop(&self, timeout: f64) -> Result<bool, Exception> {
        self.stop.store(true, Ordering::SeqCst);
        self.backend.cancel("fake_dispatcher_stop");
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
        self.deliveries.lock().unwrap().clone()
    }

    fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}
