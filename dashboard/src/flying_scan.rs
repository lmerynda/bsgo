//! One Z for the asteroid the player selected, at any speed: the scan aid (`flying_scan.py`).
//!
//! The player flies; this presses Z once while the same selected asteroid is still in scanner
//! range, then watches the selected marker for the scan colour. It reads the dashboard's live
//! observations (like Auto-fight), so it owns no capture. A colour is display evidence only,
//! not proof that this Z caused it.

use crate::diagnostics::{DiagnosticRun, DispatcherDeliveries, RunJournal, Settings, write_json};
use crate::exception::Exception;
use crate::input::{ActionRecord, BackendOptions, RecordingInputBackend};
use crate::native_input::DELIVERY_SECONDS;
use crate::manual_assist::{Reading, SnapshotProvider, same_target, target_reading};
use crate::pyjson::float;
use crate::scan_probe::{by_request, cancel_exists, input_exception, monotonic, number, reason as context, resolve};
use crate::ship::{Dispatcher, DispatcherFactory};
use crate::state::Snapshot;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `run_flying_scan(...)`'s keyword arguments past the factory, with Python's defaults.
pub struct FlyingScanOptions {
    pub observe: SnapshotProvider,
    pub expected_target: Reading,
    pub configuration: Value,
    pub profile: String,
    pub frame_size: (u32, u32),
    pub cancel_file: PathBuf,
    pub scope: String,
    pub scanner_range: f64,
    pub result_seconds: f64,
    pub delivery_timeout: f64,
}

impl FlyingScanOptions {
    pub fn new(observe: SnapshotProvider, expected_target: Reading, profile: &str, frame_size: (u32, u32), cancel_file: &Path)
        -> Self {
        FlyingScanOptions { observe, expected_target, configuration: json!({}), profile: profile.into(), frame_size,
                            cancel_file: cancel_file.into(), scope: "native".into(), scanner_range: 4000.0,
                            result_seconds: 6.0, delivery_timeout: DELIVERY_SECONDS }
    }
}

/// The selected asteroid now, moving or not: the snapshot and its reading, if any.
fn reading(observe: &SnapshotProvider) -> (Option<Arc<Snapshot>>, Option<Reading>) {
    let Ok(snapshot) = observe() else { return (None, None) };
    let current = target_reading(snapshot.as_deref(), monotonic(), false, false, true).ok();
    (snapshot, current)
}

fn still_ours(expected: &Reading, current: Option<&Reading>, scanner_range: f64) -> bool {
    current.is_some_and(|c| same_target(Some(expected), Some(c))
        && number(c.get("distance")).is_some_and(|d| d <= scanner_range))
}

fn field(snapshot: &Snapshot, name: &str) -> Option<Value> {
    snapshot.fields.get(name).filter(|f| f.valid && f.observed_at == snapshot.acquired_at).map(|f| f.value.clone())
}

/// The scanner range as Python wrote it: its default is the int 4000.
fn range_value(range: f64) -> Value {
    crate::scan_probe::int_or_float(range)
}

pub fn run_flying_scan(output: &Path, dispatcher_factory: &DispatcherFactory, options: FlyingScanOptions)
    -> Result<Map<String, Value>, Exception> {
    let o = options;
    if o.scope != "native" && o.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    let cancel_path = resolve(&o.cancel_file);
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    for (k, v) in [("scanner_range", range_value(o.scanner_range)), ("result_seconds", float(o.result_seconds)),
                   ("cancel_file", json!(cancel_path.display().to_string()))] {
        configuration.insert(k.into(), v);
    }
    let diagnostic = DiagnosticRun::new(output, &format!("{}_flying_scan", o.scope), &Value::Object(configuration),
        Settings { frame_capacity: 1, max_frames: Some(1), ..Settings::default() }).map_err(Exception::runtime)?;
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: format!("flying-scan-{}", diagnostic.journal.run_id), layout_id: o.profile.clone(),
        width: o.frame_size.0 as i64, height: o.frame_size.1 as i64,
        journal: Some(Arc::new(RunJournal(diagnostic.clone()))), ..BackendOptions::default()
    }).map_err(|e| Exception::value(e.0))?);
    let mut result = Map::new();
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("scan_inputs_sent", json!(0)),
                   ("scan_state", Value::Null), ("resource", Value::Null),
                   ("distance", o.expected_target.get("distance").cloned().unwrap_or(Value::Null)),
                   ("scan_effect_verified", json!(false)), ("unverified", json!(["scan_effect", "resource_quantity"]))] {
        result.insert(k.into(), v);
    }
    let canceled = || cancel_exists(&cancel_path);
    // Z goes down only while this is still the player's asteroid in range; the up always may.
    let (observe, expected, range, guarded_cancel) = (o.observe.clone(), o.expected_target.clone(), o.scanner_range, cancel_path.clone());
    backend.set_delivery_contract(Arc::new(move |record: &ActionRecord| {
        record.key.as_deref() == Some("Z") && (record.kind == "key_up"
            || !cancel_exists(&guarded_cancel) && still_ours(&expected, reading(&observe).1.as_ref(), range))
    }), None).map_err(Exception::runtime)?;
    let mut dispatcher: Option<Arc<dyn Dispatcher>> = None;
    let mut error: Option<String> = None;
    let body = (|| -> Result<(), Exception> {
        diagnostic.attach(None, None, None, Some(backend.clone()), None).map_err(Exception::runtime)?;
        let started = dispatcher_factory(backend.clone(), Some(Arc::new(RunJournal(diagnostic.clone()))))?;
        dispatcher = Some(started.clone());
        diagnostic.attach_dispatcher(Arc::new(DispatcherDeliveries(started.clone())));
        started.start()?;
        if !still_ours(&o.expected_target, reading(&o.observe).1.as_ref(), o.scanner_range) {
            return Err(Exception::runtime("selected_asteroid_changed_or_out_of_range"));
        }
        let (down, up) = backend.press_key("Z", &context("flying_scan_selected_asteroid")).map_err(input_exception)?;
        let deadline = monotonic() + o.delivery_timeout;
        let scanned_at = loop {
            let done = by_request(started.deliveries());
            if let Some(failure) = started.error() {
                return Err(Exception::runtime(failure));
            }
            if let (Some(pressed), Some(released)) = (done.get(&down.sequence), done.get(&up.sequence)) {
                if pressed.outcome != "injected" {
                    return Err(Exception::runtime(format!("scan_not_delivered: {}", pressed.outcome)));
                }
                break released.at;
            }
            if monotonic() >= deadline {
                return Err(Exception::runtime("scan_delivery_timeout"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        result.insert("scan_inputs_sent".into(), json!(1));
        result.insert("state".into(), json!("recorded"));
        result.insert("reason".into(), json!("scan_sent_result_unverified"));
        let until = monotonic() + o.result_seconds;
        while monotonic() < until && !canceled() {
            let (snapshot, current) = reading(&o.observe);
            if let Some(snapshot) = snapshot && snapshot.acquired_at > scanned_at
                && still_ours(&o.expected_target, current.as_ref(), o.scanner_range)
                && field(&snapshot, "selected_marker_scan_state") == Some(json!("scanned")) {
                result.insert("reason".into(), json!("scan_color_observed"));
                result.insert("scan_state".into(), json!("scanned"));
                result.insert("resource".into(), field(&snapshot, "selected_scan_resource").unwrap_or(Value::Null));
                result.insert("distance".into(), current.unwrap()["distance"].clone());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(())
    })();
    if let Err(exc) = body {
        error = Some(exc.described());
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(exc.described()));
    }
    let mut shutdown = Map::new();
    match &dispatcher {
        Some(dispatcher) => match dispatcher.stop(2.0) {
            Ok(stopped) => {
                shutdown.insert("dispatcher".into(), json!(stopped));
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
    backend.cancel("flying_scan_finished");
    backend.flush_journal();
    shutdown.insert("input_idle".into(), json!(backend.pending_requests() == 0 && backend.held_keys().is_empty()));
    // Reads the dashboard's observations.
    shutdown.insert("recognition".into(), json!(true));
    shutdown.insert("source".into(), json!(true));
    result.insert("cancel_requested".into(), json!(canceled()));
    let mut report = diagnostic.close(&shutdown, &Value::Object(result.clone()), error.as_deref(), 2.0).map_err(Exception::runtime)?;
    report["result"] = Value::Object(result.clone());
    write_json(&diagnostic.directory.join("report.json"), &report).map_err(Exception::runtime)?;
    result.insert("run_id".into(), json!(diagnostic.journal.run_id));
    result.insert("shutdown".into(), Value::Object(shutdown));
    result.insert("complete_diagnostics".into(), report["complete_diagnostics"].clone());
    Ok(result)
}
