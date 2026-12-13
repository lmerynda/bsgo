//! Bounded stationary scan experiment; input insertion never proves a scan effect
//! (`scan_probe.py`).
//!
//! The probe captures the selected target before and after one Z press. The current
//! mining recognizer has no validated scan-result classifier, so a complete run is
//! an image and delivery package for independent inspection, not mining readiness.
//!
//! Deviations: the source, recognizer and dispatcher factories are typed (`Source`,
//! `Recognizer`, `DispatcherFactory`); `_reading` returns `Err(reason)` for Python's
//! `(None, reason)`; the integral `max_distance_change` is written as an int, as Python's
//! default `5` was. The `main` command line is not ported: the dashboard is the only entry.

use crate::diagnostics::{DiagnosticRun, DispatcherDeliveries, RunJournal, Settings, write_json};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::{ActionRecord, BackendOptions, Context, InputError, RecordingInputBackend};
use crate::native_input::DeliveryRecord;
use crate::pyjson::float;
use crate::recognition::{RecognitionWorker, Recognizer, Source};
use crate::ship::{Dispatcher, DispatcherFactory};
use crate::state::{ObservationContext, Snapshot, SnapshotStore};
use crate::stationary_scan::{py_eq, stationary_scan_values};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const FIELDS: [&str; 5] = ["speed", "asteroid_selected", "distance", "target_max_hp", "target_identity"];

pub(crate) fn monotonic() -> f64 {
    crate::clock::monotonic()
}

/// `f"{type(exc).__name__}: {exc}"` of an input request error.
pub(crate) fn input_exception(error: InputError) -> Exception {
    match error {
        InputError::Rejected(message) => Exception::new("InputRejected", message),
        InputError::Overflow(message) => Exception::new("InputOverflow", message),
    }
}

pub(crate) fn reason(text: &str) -> Context {
    Context { reason: text.into(), ..Context::default() }
}

/// `Path(p).resolve()` for a path that may not exist yet.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => crate::trace::resolved(parent).map(|p| p.join(name)).unwrap_or(absolute),
        _ => absolute,
    }
}

/// `cancel_path.exists()`, an unreadable channel counting as a stop.
pub(crate) fn cancel_exists(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

/// `plain(records)`.
pub(crate) fn plain_records(records: &[ActionRecord]) -> Value {
    Value::Array(records.iter().map(ActionRecord::to_value).collect())
}

/// `plain(dispatcher.deliveries())`.
pub(crate) fn plain_deliveries(rows: &[DeliveryRecord]) -> Value {
    Value::Array(rows.iter().map(DeliveryRecord::to_value).collect())
}

/// `{d.request_sequence: d for d in dispatcher.deliveries()}`.
pub(crate) fn by_request(rows: Vec<DeliveryRecord>) -> HashMap<u64, DeliveryRecord> {
    rows.into_iter().filter_map(|d| d.request_sequence.map(|s| (s, d))).collect()
}

/// `type(v) in (int, float)` (bools excluded; JSON numbers are finite).
pub(crate) fn number(value: Option<&Value>) -> Option<f64> {
    value.filter(|v| v.is_number()).and_then(Value::as_f64)
}

/// A number as Python wrote it: an int when integral (`5`), else a float.
pub(crate) fn int_or_float(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 { json!(value as i64) } else { float(value) }
}

/// The shared tail of a probe: stop the dispatcher, the recognition worker and its source,
/// cancel the backend, and say whether input is idle (Python's `finally` blocks).
pub(crate) struct Parts<S: Source + 'static> {
    pub source: Option<Arc<Mutex<S>>>,
    pub worker: Option<Arc<Mutex<RecognitionWorker<Arc<Mutex<S>>>>>>,
    pub backend: Option<Arc<RecordingInputBackend>>,
    pub dispatcher: Option<Arc<dyn Dispatcher>>,
}

impl<S: Source + 'static> Default for Parts<S> {
    fn default() -> Self {
        Parts { source: None, worker: None, backend: None, dispatcher: None }
    }
}

impl<S: Source + 'static> Parts<S> {
    /// Build the backend, its contract, the worker and attach them to the diagnostic run.
    pub fn start(&mut self, diagnostic: &Arc<DiagnosticRun>, store: &Arc<SnapshotStore>, session: &str, profile: &str,
                 frame_size: (u32, u32), source: S, recognizer: Recognizer<S::Item>,
                 guard: crate::input::DeliveryGuard) -> Result<(), Exception> {
        let source = Arc::new(Mutex::new(source));
        self.source = Some(source.clone());
        let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
            session_id: session.into(), layout_id: profile.into(), width: frame_size.0 as i64, height: frame_size.1 as i64,
            journal: Some(Arc::new(RunJournal(diagnostic.clone()))), ..BackendOptions::default()
        }).map_err(|e| Exception::value(e.0))?);
        backend.set_delivery_contract(guard, None).map_err(Exception::runtime)?;
        self.backend = Some(backend.clone());
        let worker = Arc::new(Mutex::new(RecognitionWorker::new(source, recognizer, store.clone(), None, Some(diagnostic.clone()))));
        self.worker = Some(worker.clone());
        diagnostic.attach(Some(worker), Some(store.clone()), None, Some(backend), None).map_err(Exception::runtime)?;
        Ok(())
    }

    pub fn start_worker(&self) -> Result<(), Exception> {
        self.worker.as_ref().expect("worker").lock().unwrap().start().map_err(Exception::runtime)
    }

    pub fn end_reason(&self) -> Option<String> {
        self.worker.as_ref().and_then(|w| w.lock().unwrap().end_reason())
    }

    pub fn backend(&self) -> &Arc<RecordingInputBackend> {
        self.backend.as_ref().expect("backend")
    }

    pub fn start_dispatcher(&mut self, diagnostic: &Arc<DiagnosticRun>, factory: &DispatcherFactory)
        -> Result<Arc<dyn Dispatcher>, Exception> {
        let dispatcher = factory(self.backend().clone(), Some(Arc::new(RunJournal(diagnostic.clone()))))?;
        diagnostic.attach_dispatcher(Arc::new(DispatcherDeliveries(dispatcher.clone())));
        self.dispatcher = Some(dispatcher.clone());
        dispatcher.start()?;
        Ok(dispatcher)
    }

    /// Stop recognition and close the source; `shutdown["recognition"]` and `["source"]`.
    pub fn stop_recognition(&self, shutdown: &mut Map<String, Value>, error: &mut Option<String>) {
        let recognition = match &self.worker {
            None => true,
            Some(worker) => {
                let mut worker = worker.lock().unwrap();
                worker.stop();
                match worker.join(2.0) {
                    Ok(joined) => joined,
                    Err(exc) => {
                        error.get_or_insert(format!("recognition_stop_failure: RuntimeError: {exc}"));
                        false
                    }
                }
            }
        };
        shutdown.insert("recognition".into(), json!(recognition));
        shutdown.insert("source".into(), json!(recognition));
        if let Some(source) = &self.source && recognition
            && let Err(exc) = source.lock().unwrap_or_else(|e| e.into_inner()).close() {
            shutdown.insert("source".into(), json!(false));
            error.get_or_insert(format!("source_close_failure: RuntimeError: {exc}"));
        }
    }

    /// `backend.cancel(...)`, `flush_journal()` and `shutdown["input_idle"]`.
    pub fn cancel_backend(&self, finished: &str, shutdown: &mut Map<String, Value>) {
        if let Some(backend) = &self.backend {
            backend.cancel(finished);
            backend.flush_journal();
        }
        shutdown.insert("input_idle".into(), json!(self.backend.as_ref()
            .is_none_or(|b| b.pending_requests() == 0 && b.held_keys().is_empty())));
    }
}

/// One fresh stopped selected-asteroid reading, or why not.
#[allow(clippy::too_many_arguments)]
pub fn reading(snapshot: &Snapshot, now: f64, expected_window_id: &str, frame_size: (u32, u32),
               context: Option<&ObservationContext>, target: Option<&Map<String, Value>>, max_distance_change: f64)
    -> Result<Map<String, Value>, &'static str> {
    if snapshot.window_id != expected_window_id || snapshot.frame_size != frame_size {
        return Err("unexpected_capture_window_or_geometry");
    }
    if context.is_some_and(|c| snapshot.context() != *c) {
        return Err("observation_context_changed");
    }
    if !snapshot.healthy {
        return Err("unhealthy_image_observation");
    }
    if !(0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 2.0) {
        return Err("stale_image_observation");
    }
    let mut values = Map::new();
    for name in FIELDS {
        match snapshot.fields.get(name) {
            Some(field) if field.valid && 0.0 <= now - field.observed_at && now - field.observed_at < 2.0 => {
                values.insert(name.into(), field.value.clone());
            }
            _ => match stationary_scan_values(Some(snapshot), now).and_then(|s| s.get(name).cloned()) {
                Some(value) => {
                    values.insert(name.into(), value);
                }
                None => return Err(match name {
                    "speed" => "invalid_or_stale_speed",
                    "asteroid_selected" => "invalid_or_stale_asteroid_selected",
                    "distance" => "invalid_or_stale_distance",
                    "target_max_hp" => "invalid_or_stale_target_max_hp",
                    _ => "invalid_or_stale_target_identity",
                }),
            },
        }
    }
    let distance = number(values.get("distance"));
    let hp = number(values.get("target_max_hp"));
    if !py_eq(&values["speed"], &json!(0)) || values["asteroid_selected"] != json!(true)
        || distance.is_none_or(|d| d <= 0.0) || hp.is_none_or(|h| h <= 0.0)
        || !values["target_identity"].as_str().is_some_and(|s| !s.is_empty()) {
        return Err("stopped_selected_asteroid_required");
    }
    if let Some(target) = target {
        if !py_eq(&values["target_identity"], &target["target_identity"])
            || !py_eq(&values["target_max_hp"], &target["target_max_hp"]) {
            return Err("selected_target_changed");
        }
        if (distance.unwrap() - number(target.get("distance")).unwrap_or(f64::NAN)).abs() > max_distance_change {
            return Err("stationary_distance_changed");
        }
    }
    let mut row = Map::new();
    row.insert("sequence".into(), json!(snapshot.sequence));
    row.insert("acquisition_sequence".into(), json!(snapshot.acquisition_sequence));
    row.insert("acquired_at".into(), float(snapshot.acquired_at));
    row.insert("published_at".into(), float(snapshot.published_at));
    row.insert("context".into(), snapshot.context().plain());
    row.extend(values);
    Ok(row)
}

/// `run_scan_probe(...)`'s keyword arguments past the factories, with Python's defaults.
#[derive(Debug, Clone)]
pub struct ScanProbeOptions {
    pub configuration: Value,
    pub profile: String,
    pub expected_window_id: String,
    pub frame_size: (u32, u32),
    pub safe_scene_assessed: bool,
    pub scope: String,
    pub baseline_seconds: f64,
    pub after_seconds: f64,
    pub max_distance_change: f64,
    pub cancel_file: Option<PathBuf>,
}

impl ScanProbeOptions {
    pub fn new(configuration: Value, profile: &str, expected_window_id: &str, frame_size: (u32, u32),
               safe_scene_assessed: bool) -> Self {
        ScanProbeOptions { configuration, profile: profile.into(), expected_window_id: expected_window_id.into(), frame_size,
                           safe_scene_assessed, scope: "native".into(), baseline_seconds: 4.0, after_seconds: 8.0,
                           max_distance_change: 5.0, cancel_file: None }
    }
}

struct Shared {
    context: Option<ObservationContext>,
    target: Option<Map<String, Value>>,
    request_at: Option<f64>,
}

/// Run one image-gated Z press with injected seams for pixel-only tests.
pub fn run_scan_probe<S, F, R>(output: &Path, source_factory: F, recognizer_factory: R, dispatcher_factory: &DispatcherFactory,
                               options: ScanProbeOptions) -> Result<Map<String, Value>, Exception>
where S: Source + 'static, F: FnOnce() -> Result<S, Exception>, R: FnOnce() -> Result<Recognizer<S::Item>, Exception> {
    let o = options;
    if !o.safe_scene_assessed {
        return Err(Exception::value("fresh_safe_scene_assessment_required"));
    }
    if o.scope != "native" && o.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    if o.cancel_file.as_ref().is_some_and(|p| p.to_string_lossy().trim().is_empty()) {
        return Err(Exception::value("cancel_file"));
    }
    let cancel_path = o.cancel_file.as_deref().map(resolve);
    for (name, value, limit) in [("baseline_seconds", o.baseline_seconds, 8.0), ("after_seconds", o.after_seconds, 10.0),
                                 ("max_distance_change", o.max_distance_change, 20.0)] {
        if !value.is_finite() || !(0.0 < value && value <= limit) {
            return Err(Exception::value(name));
        }
    }
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    configuration.insert("safe_scene_assessed".into(), json!(true));
    configuration.insert("baseline_seconds".into(), float(o.baseline_seconds));
    configuration.insert("after_seconds".into(), float(o.after_seconds));
    configuration.insert("max_distance_change".into(), int_or_float(o.max_distance_change));
    configuration.insert("cancel_file".into(), json!(cancel_path.as_ref().map(|p| p.display().to_string())));
    configuration.insert("mission_started".into(), json!(false));
    let diagnostic = DiagnosticRun::new(output, &format!("{}_stationary_scan_probe", o.scope), &Value::Object(configuration),
        Settings { frame_capacity: 32, max_frames: Some(64), ..Settings::default() }).map_err(Exception::runtime)?;
    let mut parts: Parts<S> = Parts::default();
    let store = Arc::new(SnapshotStore::new(256).expect("capacity"));
    let started = monotonic();
    let mut baseline: Vec<Value> = Vec::new();
    let mut after: Vec<Map<String, Value>> = Vec::new();
    let shared = Arc::new(Mutex::new(Shared { context: None, target: None, request_at: None }));
    let mut requests: Vec<ActionRecord> = Vec::new();
    let mut observed_sequence = 0u64;
    let mut shutdown = Map::new();
    let mut error: Option<String> = None;
    let cancel_seen = Arc::new(AtomicBool::new(false));
    let mut result = Map::new();
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("mining_ready", json!(false)),
                   ("cancel_requested", json!(false)), ("scan_effect_verified", json!(false)), ("baseline", json!([])),
                   ("after", json!([])), ("scan_requests", json!([])), ("scan_deliveries", json!([])),
                   ("post_delivery_sequences", json!([])),
                   ("unverified", json!(["scan_result", "resource_classification", "mining", "inventory",
                                         "combat_detection", "hull_health"]))] {
        result.insert(k.into(), v);
    }

    let canceled = {
        let (diagnostic, cancel_path, cancel_seen) = (diagnostic.clone(), cancel_path.clone(), cancel_seen.clone());
        Arc::new(move || -> bool {
            let Some(path) = &cancel_path else { return false };
            let requested = cancel_exists(path);
            if requested && !cancel_seen.swap(true, Ordering::SeqCst) {
                diagnostic.submit(&json!({"event": "scan_probe_cancel_requested", "at": float(monotonic()),
                                          "path": path.display().to_string()}));
            }
            requested
        })
    };

    let guard = {
        let (shared, store, canceled) = (shared.clone(), store.clone(), canceled.clone());
        let (window, frame_size, change) = (o.expected_window_id.clone(), o.frame_size, o.max_distance_change);
        Arc::new(move |record: &ActionRecord| -> bool {
            let request_at = shared.lock().unwrap().request_at;
            if record.key.as_deref() != Some("Z") || record.kind != "key_down" || request_at.is_none() || canceled() {
                return false;
            }
            let now = monotonic();
            let Some(snapshot) = store.latest() else { return false };
            if !(0.0 <= now - request_at.unwrap() && now - request_at.unwrap() < 1.0) {
                return false;
            }
            let state = shared.lock().unwrap();
            reading(&snapshot, now, &window, frame_size, state.context.as_ref(), state.target.as_ref(), change).is_ok()
        })
    };

    let body = (|| -> Result<(), Exception> {
        if canceled() {
            return Err(Exception::runtime("cancel_requested"));
        }
        let source = source_factory()?;
        let recognizer = recognizer_factory()?;
        parts.start(&diagnostic, &store, &format!("scan-{}", diagnostic.journal.run_id), &o.profile, o.frame_size,
                    source, recognizer, guard)?;
        diagnostic.update_execution(Update { phase: Some("baseline".into()),
            processing: Some("checking stopped selected asteroid".into()),
            waiting_for: Some("two fresh stationary same-target images".into()),
            expected_next_step: Some("request Z only if the stationary baseline passes".into()), ..Update::default() });
        parts.start_worker()?;
        let baseline_deadline = started + o.baseline_seconds;
        let overall_deadline = started + o.baseline_seconds + o.after_seconds + 2.0;
        let mut finished = false;
        while monotonic() < overall_deadline {
            if canceled() {
                return Err(Exception::runtime("cancel_requested"));
            }
            let snapshot = store.wait_for_sequence(observed_sequence, 0.025).map_err(|e| Exception::value(e.0))?;
            let now = monotonic();
            if let Some(snapshot) = &snapshot {
                if snapshot.sequence != observed_sequence + 1 {
                    return Err(Exception::runtime("uninspected_observation_sequence"));
                }
                observed_sequence = snapshot.sequence;
                let row = {
                    let state = shared.lock().unwrap();
                    reading(snapshot, now, &o.expected_window_id, o.frame_size, state.context.as_ref(),
                            state.target.as_ref(), o.max_distance_change)
                }.map_err(Exception::runtime)?;
                {
                    let mut state = shared.lock().unwrap();
                    if state.context.is_none() {
                        state.context = Some(snapshot.context());
                        state.target = Some(row.clone());
                    }
                }
                let request_at = shared.lock().unwrap().request_at;
                diagnostic.submit(&json!({"event": "scan_probe_reading",
                    "phase": if request_at.is_none() { "baseline" } else { "after_request" }, "reading": row}));
                if request_at.is_none() {
                    baseline.push(Value::Object(row));
                    result.insert("baseline".into(), Value::Array(baseline.clone()));
                    if baseline.len() >= 2 {
                        if canceled() {
                            return Err(Exception::runtime("cancel_requested"));
                        }
                        parts.start_dispatcher(&diagnostic, dispatcher_factory)?;
                        let at = monotonic();
                        shared.lock().unwrap().request_at = Some(at);
                        let (down, up) = parts.backend().press_key("Z", &reason("stationary_scan_probe")).map_err(input_exception)?;
                        requests = vec![down, up];
                        result.insert("scan_requests".into(), plain_records(&requests));
                        diagnostic.update_execution(Update { phase: Some("scanning".into()),
                            processing: Some("retaining post-scan images".into()),
                            waiting_for: Some("Z delivery and fresh post-delivery observations".into()),
                            expected_next_step: Some("finalize the scan recording; resource classification remains unsupported".into()),
                            progress: Some("one Z press requested".into()), ..Update::default() });
                        diagnostic.submit(&json!({"event": "scan_probe_requested", "at": float(at),
                            "baseline_sequences": baseline.iter().map(|r| r["sequence"].clone()).collect::<Vec<_>>()}));
                    }
                } else {
                    after.push(row);
                    result.insert("after".into(), Value::Array(after.iter().cloned().map(Value::Object).collect()));
                }
            }
            let request_at = shared.lock().unwrap().request_at;
            if request_at.is_none() && now >= baseline_deadline {
                return Err(Exception::runtime("baseline_timeout"));
            }
            if request_at.is_some_and(|at| now >= at + o.after_seconds) {
                finished = true;
                break;
            }
            if let Some(end) = parts.end_reason() && snapshot.is_none() {
                return Err(Exception::runtime(format!("recognition_ended:{end}")));
            }
        }
        if !finished {
            return Err(Exception::runtime("scan_probe_timeout"));
        }
        let Some(dispatcher) = parts.dispatcher.clone().filter(|_| after.len() >= 2) else {
            return Err(Exception::runtime("post_scan_images_missing"));
        };
        let deliveries = by_request(dispatcher.deliveries());
        let linked: Vec<Option<&DeliveryRecord>> = requests.iter().map(|r| deliveries.get(&r.sequence)).collect();
        result.insert("scan_deliveries".into(), plain_deliveries(&linked.iter().flatten().map(|d| (*d).clone()).collect::<Vec<_>>()));
        if linked.len() != 2 || linked.iter().any(|d| d.is_none_or(|d| d.outcome != "injected")) {
            return Err(Exception::runtime("scan_input_not_delivered"));
        }
        let up_at = linked[1].unwrap().at;
        let post: Vec<Value> = after.iter().filter(|r| r["acquired_at"].as_f64().unwrap() > up_at).map(|r| r["sequence"].clone()).collect();
        result.insert("post_delivery_sequences".into(), Value::Array(post.clone()));
        if linked[0].unwrap().kind != "key_down" || linked[1].unwrap().kind != "key_up" || post.len() < 2 {
            return Err(Exception::runtime("fresh_post_scan_image_missing"));
        }
        result.insert("state".into(), json!("recorded"));
        result.insert("reason".into(), json!("scan_effect_unverified"));
        Ok(())
    })();
    if let Err(exc) = body {
        error = Some(exc.described());
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(exc.described()));
    }
    diagnostic.update_execution(Update { phase: Some("cleanup".into()),
        processing: Some("stopping scan workers and flushing evidence".into()),
        waiting_for: Some("dispatcher, recognition and diagnostic writers to stop".into()),
        expected_next_step: Some("publish the scan recording or blocker".into()), blocker: error.clone(), ..Update::default() });
    match &parts.dispatcher {
        Some(dispatcher) => match dispatcher.stop(2.0) {
            Ok(stopped) => {
                shutdown.insert("dispatcher".into(), json!(stopped));
                result.insert("scan_deliveries".into(), plain_deliveries(&dispatcher.deliveries()));
                result.insert("dispatcher_error".into(), json!(dispatcher.error()));
            }
            Err(exc) => {
                shutdown.insert("dispatcher".into(), json!(false));
                error.get_or_insert(format!("dispatcher_stop_failure: {}", exc.described()));
            }
        },
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    parts.stop_recognition(&mut shutdown, &mut error);
    parts.cancel_backend("scan_probe_finished", &mut shutdown);
    if canceled() {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("cancel_requested"));
        result.insert("cancel_requested".into(), json!(true));
    }
    let mut report = diagnostic.close(&shutdown, &Value::Object(result.clone()), error.as_deref(), 2.0).map_err(Exception::runtime)?;
    let complete = report["complete_diagnostics"].as_bool() == Some(true);
    if !complete || !shutdown.values().all(|v| v == &json!(true)) || crate::manual_assist::truthy(result.get("dispatcher_error")) {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("incomplete_diagnostic_evidence"));
    }
    report["result"] = Value::Object(result.clone());
    write_json(&diagnostic.directory.join("report.json"), &report).map_err(Exception::runtime)?;
    let mut out = Map::new();
    out.insert("run_id".into(), json!(diagnostic.journal.run_id));
    out.insert("complete_diagnostics".into(), json!(complete));
    out.insert("shutdown".into(), Value::Object(shutdown));
    out.extend(result);
    write_json(&diagnostic.directory.join("scan-probe.json"), &Value::Object(out.clone())).map_err(Exception::runtime)?;
    Ok(out)
}
