//! Supervised one-notch thrust calibration with image-observed motion and stop
//! (`throttle_probe.py`).
//!
//! Deviations: the factories are typed as in `scan_probe`; the probe's shared variables (read by
//! the safety watchdog thread and the input guard as well) live in one mutex. The `main` command
//! line is not ported: the dashboard is the only entry.

use crate::diagnostics::{DiagnosticRun, Settings, write_json};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::ActionRecord;
use crate::pyjson::float;
use crate::recognition::{Recognizer, Source};
use crate::scan_probe::{Parts, by_request, cancel_exists, input_exception, monotonic, number, plain_deliveries,
                        plain_records, reason as context};
use crate::ship::DispatcherFactory;
use crate::state::{ObservationContext, Snapshot, SnapshotStore};
use crate::stationary_scan::py_eq;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const VALUE_FIELDS: [&str; 8] = ["speed", "distance", "asteroid_selected", "target_identity", "target_portrait",
                                 "target_max_hp", "hull_current", "hull_max"];
const REJECTION_FIELDS: [&str; 7] = ["speed", "distance", "target_identity", "target_portrait", "target_max_hp",
                                     "hull_current", "hull_max"];

/// `run_throttle_probe(...)`'s keyword arguments past the factories, with Python's defaults.
#[derive(Debug, Clone)]
pub struct ThrottleProbeOptions {
    pub configuration: Value,
    pub profile: String,
    pub expected_window_id: String,
    pub frame_size: (u32, u32),
    pub wheel_point: (i64, i64),
    pub wheel_steps: i64,
    pub clear_corridor_assessed: bool,
    pub aligned_heading_assessed: bool,
    pub safe_stopped_scene_assessed: bool,
    pub flight_point_assessed: bool,
    pub scope: String,
    pub sample_interval: f64,
    pub baseline_seconds: f64,
    pub stop_seconds: f64,
    pub travel_budget: f64,
    pub cancel_file: Option<PathBuf>,
    pub brake_at: Option<f64>,
}

impl ThrottleProbeOptions {
    /// Every supervisor assessment given; the rest at Python's defaults.
    pub fn new(configuration: Value, profile: &str, expected_window_id: &str, frame_size: (u32, u32),
               wheel_point: (i64, i64), wheel_steps: i64) -> Self {
        ThrottleProbeOptions {
            configuration, profile: profile.into(), expected_window_id: expected_window_id.into(), frame_size, wheel_point,
            wheel_steps, clear_corridor_assessed: true, aligned_heading_assessed: true, safe_stopped_scene_assessed: true,
            flight_point_assessed: true, scope: "native".into(), sample_interval: 5.0, baseline_seconds: 12.0,
            stop_seconds: 35.0, travel_budget: 300.0, cancel_file: None, brake_at: None,
        }
    }
}

#[derive(Default)]
struct State {
    initial: Option<Map<String, Value>>,
    context: Option<ObservationContext>,
    wheel_request: Vec<ActionRecord>,
    wheel_requested_at: Option<f64>,
    brake_records: Vec<ActionRecord>,
    brake_time: Option<f64>,
    brake_reason: Option<String>,
    blocker: Option<String>,
    stop_attempts: u32,
    stop_failure: Option<String>,
    first_rejection: Option<Value>,
    brake_requests: Value,
}

struct Probe {
    o: ThrottleProbeOptions,
    transit_mode: bool,
    cancel_path: Option<PathBuf>,
    diagnostic: Arc<DiagnosticRun>,
    store: Arc<SnapshotStore>,
    state: Mutex<State>,
    stop_lock: Mutex<()>,
    canceled_seen: AtomicBool,
    backend: Mutex<Option<Arc<crate::input::RecordingInputBackend>>>,
}

impl Probe {
    fn canceled(&self) -> bool {
        let Some(path) = &self.cancel_path else { return false };
        let exists = cancel_exists(path);
        if exists {
            self.canceled_seen.store(true, Ordering::SeqCst);
        }
        exists
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reject(&self, reason: &str, snapshot: Option<&Snapshot>) {
        let waiting = self.lock().wheel_requested_at.is_some();
        self.diagnostic.update_execution(Update { reason: Some(reason.into()), blocker: Some(reason.into()),
            waiting_for: waiting.then(|| "fresh stop evidence".into()), ..Update::default() });
        let mut state = self.lock();
        if state.first_rejection.is_none() {
            let mut fields = Map::new();
            for name in REJECTION_FIELDS {
                match snapshot.and_then(|s| s.fields.get(name)) {
                    None => {
                        fields.insert(name.into(), json!("missing"));
                    }
                    Some(field) if !field.valid => {
                        fields.insert(name.into(), json!(field.reason));
                    }
                    _ => {}
                }
            }
            let rejection = json!({"reason": reason.chars().take(200).collect::<String>(),
                "observation_sequence": snapshot.map(|s| s.sequence),
                "acquisition_sequence": snapshot.map(|s| s.acquisition_sequence), "field_reasons": fields});
            state.first_rejection = Some(rejection.clone());
            drop(state);
            let mut event = json!({"event": "throttle_first_rejection"});
            event.as_object_mut().unwrap().extend(rejection.as_object().unwrap().clone());
            self.diagnostic.submit(&event);
        }
    }

    fn valid(&self, snapshot: &Snapshot, now: f64) -> Result<Map<String, Value>, String> {
        let (context, initial) = {
            let state = self.lock();
            (state.context.clone(), state.initial.clone())
        };
        if !snapshot.healthy || snapshot.window_id != self.o.expected_window_id || snapshot.frame_size != self.o.frame_size
            || context.as_ref().is_some_and(|c| snapshot.context() != *c)
            || !(0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 7.0) {
            return Err("invalid_or_stale_capture_context".into());
        }
        let mut values = Map::new();
        for name in VALUE_FIELDS {
            match snapshot.fields.get(name) {
                Some(field) if field.valid && field.observed_at == snapshot.acquired_at
                    && 0.0 <= now - field.observed_at && now - field.observed_at < 7.0 => {
                    values.insert(name.into(), field.value.clone());
                }
                _ => return Err(format!("invalid_or_stale_{name}")),
            }
        }
        let speed = number(values.get("speed"));
        let distance = number(values.get("distance"));
        let hp = number(values.get("target_max_hp"));
        let hull_max = number(values.get("hull_max"));
        let hull = number(values.get("hull_current"));
        let portrait_ok = values["target_portrait"].as_array().is_some_and(|cells| cells.len() == 144
            && cells.iter().all(Value::is_number));
        if speed.is_none_or(|s| !(0.0..=44.0).contains(&s)) || distance.is_none_or(|d| d < 0.0)
            || values["asteroid_selected"] != json!(true)
            || !values["target_identity"].as_str().is_some_and(|s| s.starts_with("asteroid:"))
            || hp.is_none_or(|h| h <= 0.0) || !portrait_ok || hull_max.is_none_or(|h| h <= 0.0) || hull.is_none()
            || !py_eq(&values["hull_current"], &values["hull_max"]) {
            return Err("invalid_target_speed_or_full_hull".into());
        }
        if let Some(initial) = &initial {
            let cells = |v: &Value| v.as_array().cloned().unwrap_or_default();
            let difference: f64 = cells(&values["target_portrait"]).iter().zip(cells(&initial["target_portrait"]).iter())
                .map(|(a, b)| (a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0)).abs()).sum::<f64>() / 144.0;
            if !py_eq(&values["target_identity"], &initial["target_identity"])
                || !py_eq(&values["target_max_hp"], &initial["target_max_hp"])
                || !py_eq(&values["hull_max"], &initial["hull_max"]) || difference > 0.75 {
                return Err("selected_target_or_hull_changed".into());
            }
        }
        let mut row = Map::new();
        row.insert("sequence".into(), json!(snapshot.sequence));
        row.insert("acquisition_sequence".into(), json!(snapshot.acquisition_sequence));
        row.insert("acquired_at".into(), float(snapshot.acquired_at));
        row.insert("published_at".into(), float(snapshot.published_at));
        row.extend(values);
        Ok(row)
    }

    fn speed_zero(&self, snapshot: &Snapshot, now: f64) -> bool {
        let context = self.lock().context.clone();
        let field = snapshot.fields.get("speed");
        snapshot.healthy && snapshot.window_id == self.o.expected_window_id && snapshot.frame_size == self.o.frame_size
            && Some(snapshot.context()) == context && 0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 7.0
            && field.is_some_and(|f| f.valid && f.observed_at == snapshot.acquired_at && f.value.is_number()
                && py_eq(&f.value, &json!(0)))
    }

    fn input_guard(&self, record: &ActionRecord) -> bool {
        let (wheel_request, wheel_requested_at, brake_time, stop_failure, initial) = {
            let state = self.lock();
            (state.wheel_request.first().map(|r| r.sequence), state.wheel_requested_at, state.brake_time,
             state.stop_failure.is_some(), state.initial.clone())
        };
        if record.kind != "mouse_wheel" || wheel_request.is_some_and(|s| record.sequence != s) {
            return false;
        }
        if self.canceled() || brake_time.is_some() || stop_failure {
            return false;
        }
        let Some(snapshot) = self.store.latest() else { return false };
        match self.valid(&snapshot, monotonic()) {
            Ok(row) => {
                let (Some(initial), Some(at)) = (initial, wheel_requested_at) else { return false };
                py_eq(&row["speed"], &json!(0))
                    && (row["distance"].as_f64().unwrap() - initial["distance"].as_f64().unwrap()).abs() <= 5.0
                    && monotonic() - at < 2.0
            }
            Err(_) => false,
        }
    }

    fn stop_ship(&self, reason: &str) {
        let _guard = self.stop_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(backend) = self.backend.lock().unwrap().clone() else { return };
        {
            let mut state = self.lock();
            if state.wheel_requested_at.is_none() || state.brake_time.is_some() || state.stop_attempts >= 2 {
                return;
            }
            state.stop_attempts += 1;
        }
        match backend.request_cleanup_stop("PageDown", &format!("throttle_{reason}"), None, None) {
            Ok((down, up)) => {
                let at = monotonic();
                let blocker = {
                    let mut state = self.lock();
                    state.brake_records = vec![down, up];
                    state.brake_time = Some(at);
                    state.brake_reason = Some(reason.into());
                    state.brake_requests = plain_records(&state.brake_records);
                    state.blocker.clone()
                };
                self.diagnostic.update_execution(Update { phase: Some("braking".into()),
                    processing: Some("checking the requested stop".into()),
                    waiting_for: Some("PageDown delivery and two fresh zero-speed images".into()),
                    expected_next_step: Some("finalize the checked stop or blocker".into()), reason: Some(reason.into()),
                    blocker, progress: Some("PageDown cleanup stop requested".into()), ..Update::default() });
                self.diagnostic.submit(&json!({"event": "throttle_brake_requested", "reason": reason, "at": float(at)}));
            }
            Err(error) => {
                let failure = format!("cleanup_request_failure: {}", input_exception(error).described());
                self.lock().stop_failure = Some(failure.clone());
                self.diagnostic.submit(&json!({"event": "throttle_brake_request_failed", "reason": failure}));
            }
        }
    }

    fn set_blocker(&self, reason: &str) {
        let mut state = self.lock();
        if state.blocker.is_none() {
            state.blocker = Some(reason.into());
        }
    }

    fn watchdog_run(&self, end: &crate::sync::Event) {
        while !end.wait(Some(0.05)) {
            if self.canceled() {
                self.stop_ship("cancel_requested");
            }
            let (wheel_requested_at, brake_time, initial) = {
                let state = self.lock();
                (state.wheel_requested_at, state.brake_time, state.initial.clone())
            };
            if wheel_requested_at.is_none() || brake_time.is_some() {
                continue;
            }
            let now = monotonic();
            let snapshot = self.store.latest();
            if snapshot.as_ref().is_none_or(|s| now - s.acquired_at >= 7.0) {
                self.set_blocker("stale_image_watchdog");
                self.reject("stale_image_watchdog", snapshot.as_deref());
                self.stop_ship("stale_image_watchdog");
                continue;
            }
            let snapshot = snapshot.unwrap();
            match self.valid(&snapshot, now) {
                Ok(row) => {
                    let distance = row["distance"].as_f64().unwrap();
                    if row["speed"].as_f64().unwrap() >= 32.9 {
                        self.set_blocker("full_speed_not_partial");
                        self.reject("full_speed_not_partial", Some(&snapshot));
                        self.stop_ship("full_speed");
                    } else if !self.transit_mode && initial.as_ref()
                        .is_some_and(|i| i["distance"].as_f64().unwrap() - distance >= self.o.travel_budget) {
                        self.set_blocker("travel_budget_reached");
                        self.reject("travel_budget_reached", Some(&snapshot));
                        self.stop_ship("travel_budget");
                    } else if self.transit_mode && distance <= self.o.brake_at.unwrap() {
                        self.stop_ship("range_threshold");
                    }
                }
                Err(exc) => {
                    self.set_blocker(&exc);
                    self.reject(&exc, Some(&snapshot));
                    self.stop_ship("invalid_image_watchdog");
                }
            }
        }
    }
}

pub fn run_throttle_probe<S, F, R>(output: &Path, source_factory: F, recognizer_factory: R,
                                   dispatcher_factory: &DispatcherFactory, options: ThrottleProbeOptions)
    -> Result<Map<String, Value>, Exception>
where S: Source + 'static, F: FnOnce() -> Result<S, Exception>, R: FnOnce() -> Result<Recognizer<S::Item>, Exception> {
    let o = options;
    if !(o.clear_corridor_assessed && o.aligned_heading_assessed && o.safe_stopped_scene_assessed && o.flight_point_assessed) {
        return Err(Exception::value("fresh_supervisor_assessments_required"));
    }
    if (o.scope != "native" && o.scope != "synthetic") || o.sample_interval != 5.0 {
        return Err(Exception::value("five_second_native_calibration_required"));
    }
    let (x, y) = o.wheel_point;
    if !(o.wheel_steps == -1 || o.wheel_steps == 1) || !(0 <= x && x < o.frame_size.0 as i64)
        || !(0 <= y && y < o.frame_size.1 as i64) {
        return Err(Exception::value("one_notch_and_pinned_frame_point_required"));
    }
    for (name, value, low, high) in [("baseline_seconds", o.baseline_seconds, 1.0, 30.0), ("stop_seconds", o.stop_seconds, 1.0, 45.0),
                                     ("travel_budget", o.travel_budget, 50.0, 300.0)] {
        if !value.is_finite() || !(low <= value && value <= high) {
            return Err(Exception::value(name));
        }
    }
    if o.brake_at.is_some_and(|b| b != 800.0) {
        return Err(Exception::value("reduced_speed_transit_requires_brake_at_800"));
    }
    let transit_mode = o.brake_at.is_some();
    let range_threshold = o.brake_at.map_or(Value::Null, float);
    let cancel_path = o.cancel_file.as_deref().map(crate::scan_probe::resolve);
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    for (k, v) in [("wheel_point", json!([x, y])), ("wheel_steps", json!(o.wheel_steps)), ("sample_interval", float(o.sample_interval)),
                   ("maximum_image_age", json!(7.0)),
                   ("travel_budget", if transit_mode { Value::Null } else { float(o.travel_budget) }),
                   ("mode", json!(if transit_mode { "reduced_speed_transit" } else { "one_notch_calibration" })),
                   ("brake_at", range_threshold.clone()),
                   ("final_range_acceptance", if transit_mode { json!([700, 800]) } else { Value::Null }),
                   ("cancel_file", json!(cancel_path.as_ref().map(|p| p.display().to_string()))),
                   ("supervisor_assumptions", json!({"clear_corridor": true, "aligned_heading": true,
                                                     "safe_stopped_scene": true, "flight_point": true})),
                   ("mining_ready", json!(false))] {
        configuration.insert(k.into(), v);
    }
    let diagnostic = DiagnosticRun::new(output, &format!("{}_throttle_probe", o.scope), &Value::Object(configuration),
        Settings { frame_capacity: 32, max_frames: None, ..Settings::default() }).map_err(Exception::runtime)?;
    let store = Arc::new(SnapshotStore::new(256).expect("capacity"));
    let probe = Arc::new(Probe { o: o.clone(), transit_mode, cancel_path, diagnostic: diagnostic.clone(), store: store.clone(),
        state: Mutex::new(State { brake_requests: json!([]), ..State::default() }), stop_lock: Mutex::new(()),
        canceled_seen: AtomicBool::new(false), backend: Mutex::new(None) });
    let mut parts: Parts<S> = Parts::default();
    let watchdog_end = Arc::new(crate::sync::Event::new());
    let mut watchdog: Option<std::thread::JoinHandle<()>> = None;
    let (mut baseline, mut motion, mut stop_images, mut stopped_target_ranges): (Vec<Map<String, Value>>, Vec<Map<String, Value>>, Vec<u64>, Vec<Value>) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut stable: Vec<u64> = Vec::new();
    let (mut observed_sequence, mut acquisition_sequence) = (0u64, -1i64);
    let mut shutdown = Map::new();
    let mut error: Option<String> = None;
    let mut result = Map::new();
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("mining_ready", json!(false)),
                   ("baseline", json!([])), ("motion", json!([])), ("stable_motion_sequences", json!([])),
                   ("stop_observation_sequences", json!([])), ("wheel_requests", json!([])), ("brake_requests", json!([])),
                   ("deliveries", json!([])), ("first_rejection", Value::Null), ("observed_partial_speed", Value::Null),
                   ("final_stop_observed", json!(false)), ("final_stop_distance", Value::Null), ("brake_at", range_threshold.clone()),
                   ("stopped_target_ranges", json!([])),
                   ("unverified", json!(["throttle_setting", "other_wheel_direction", "combat_detection", "resource", "mining",
                                         "inventory"]))] {
        result.insert(k.into(), v);
    }

    let body = (|| -> Result<(), Exception> {
        if probe.canceled() {
            return Err(Exception::value("cancel_requested_before_input"));
        }
        let source = source_factory()?;
        let guard_probe = probe.clone();
        let recognizer = recognizer_factory()?;
        parts.start(&diagnostic, &store, &format!("throttle-{}", diagnostic.journal.run_id), &o.profile, o.frame_size, source,
                    recognizer, Arc::new(move |record: &ActionRecord| guard_probe.input_guard(record)))?;
        *probe.backend.lock().unwrap() = parts.backend.clone();
        diagnostic.update_execution(Update { phase: Some("baseline".into()),
            processing: Some("checking stopped target and full hull".into()),
            waiting_for: Some("two fresh stationary same-target images".into()),
            expected_next_step: Some("request one wheel notch only if the baseline passes".into()), ..Update::default() });
        parts.start_worker()?;
        let baseline_deadline = monotonic() + o.baseline_seconds;
        loop {
            let wheel_requested = probe.lock().wheel_requested_at.is_some();
            if probe.canceled() {
                if !wheel_requested {
                    probe.set_blocker("cancel_requested_before_input");
                    break;
                }
                probe.stop_ship("cancel_requested");
            }
            let snapshot = store.wait_for_sequence(observed_sequence, 0.025).map_err(|e| Exception::value(e.0))?;
            let now = monotonic();
            if let Some(snapshot) = &snapshot {
                if snapshot.sequence != observed_sequence + 1 || snapshot.acquisition_sequence as i64 <= acquisition_sequence {
                    probe.set_blocker("observation_sequence_gap");
                    let blocker = probe.lock().blocker.clone().unwrap();
                    probe.reject(&blocker, Some(snapshot));
                    probe.stop_ship("observation_gap");
                }
                observed_sequence = snapshot.sequence;
                acquisition_sequence = snapshot.acquisition_sequence as i64;
                let (wheel_requested, brake_time) = {
                    let state = probe.lock();
                    (state.wheel_requested_at.is_some(), state.brake_time)
                };
                if !wheel_requested {
                    if probe.lock().blocker.is_some() {
                        break;
                    }
                    let attempt = (|| -> Result<bool, String> {
                        let row = probe.valid(snapshot, now)?;
                        if !py_eq(&row["speed"], &json!(0)) {
                            return Err("stopped_baseline_required".into());
                        }
                        let initial = probe.lock().initial.clone();
                        match initial {
                            None => {
                                let mut state = probe.lock();
                                state.initial = Some(row.clone());
                                state.context = Some(snapshot.context());
                            }
                            Some(initial) if (row["distance"].as_f64().unwrap() - initial["distance"].as_f64().unwrap()).abs() > 5.0 => {
                                return Err("baseline_distance_changed".into());
                            }
                            _ => {}
                        }
                        baseline.push(row);
                        Ok(baseline.len() >= 2)
                    })();
                    match attempt {
                        Err(exc) => {
                            probe.set_blocker(&exc);
                            probe.reject(&exc, Some(snapshot));
                            break;
                        }
                        Ok(true) => {
                            if probe.canceled() {
                                probe.lock().blocker = Some("cancel_requested_before_input".into());
                                break;
                            }
                            parts.start_dispatcher(&diagnostic, dispatcher_factory)?;
                            probe.lock().wheel_requested_at = Some(monotonic());
                            let (watched, end) = (probe.clone(), watchdog_end.clone());
                            watchdog = Some(std::thread::Builder::new().name("throttle-safety-watchdog".into())
                                .spawn(move || watched.watchdog_run(&end)).map_err(|e| Exception::runtime(e.to_string()))?);
                            let record = parts.backend().wheel_mouse(x, y, o.wheel_steps, &context("supervised_one_notch_thrust"))
                                .map_err(input_exception)?;
                            probe.lock().wheel_request = vec![record.clone()];
                            result.insert("wheel_requests".into(), plain_records(&[record]));
                            diagnostic.update_execution(Update { phase: Some("slow_approach".into()),
                                processing: Some("checking wheel delivery and partial motion".into()),
                                waiting_for: Some("three stable closing post-delivery motion images".into()),
                                expected_next_step: Some("brake at the configured range or after the calibration evidence".into()),
                                progress: Some("one wheel notch requested".into()), ..Update::default() });
                        }
                        Ok(false) => {}
                    }
                } else if brake_time.is_none() {
                    let attempt = (|| -> Result<(), String> {
                        let row = probe.valid(snapshot, now)?;
                        motion.push(row.clone());
                        let initial = probe.lock().initial.clone().unwrap();
                        let initial_distance = initial["distance"].as_f64().unwrap();
                        let (distance, speed) = (row["distance"].as_f64().unwrap(), row["speed"].as_f64().unwrap());
                        if !transit_mode && initial_distance - distance >= o.travel_budget {
                            return Err("travel_budget_reached".into());
                        }
                        if speed >= 32.9 {
                            return Err("full_speed_not_partial".into());
                        }
                        let wheel = probe.lock().wheel_request.first().map(|r| r.sequence);
                        let dispatcher = parts.dispatcher.clone().unwrap();
                        let delivery = dispatcher.deliveries().into_iter().find(|d| wheel.is_some() && d.request_sequence == wheel);
                        if delivery.as_ref().is_some_and(|d| d.outcome != "injected") {
                            return Err("wheel_input_not_delivered".into());
                        }
                        if let Some(delivery) = delivery.filter(|d| row["acquired_at"].as_f64().unwrap() > d.at) {
                            if py_eq(&row["speed"], &json!(0)) {
                                stable.clear();
                                let zeros = motion.iter().filter(|r| r["acquired_at"].as_f64().unwrap() > delivery.at
                                    && py_eq(&r["speed"], &json!(0))).count();
                                if zeros >= 2 {
                                    return Err("no_motion_after_wheel".into());
                                }
                            } else {
                                let at = |back: usize| motion[motion.len() - back]["distance"].as_f64().unwrap();
                                if motion.len() >= 2 && distance > at(2) + 3.0 {
                                    return Err("target_not_closing".into());
                                }
                                if motion.len() >= 3 && distance >= at(3) - 3.0 {
                                    return Err("distance_not_closing".into());
                                }
                                if initial_distance - distance > 5.0 {
                                    if let Some(last) = stable.last() {
                                        let prior = motion.iter().find(|r| r["sequence"] == json!(last)).unwrap();
                                        if (speed - prior["speed"].as_f64().unwrap()).abs() > 0.3 {
                                            stable.clear();
                                        }
                                    }
                                    stable.push(row["sequence"].as_u64().unwrap());
                                }
                                if stable.len() >= 3 {
                                    result.insert("observed_partial_speed".into(), row["speed"].clone());
                                    let wheel_sequences: Vec<u64> = probe.lock().wheel_request.iter().map(|r| r.sequence).collect();
                                    diagnostic.update_execution(Update { phase: Some("slow_approach".into()),
                                        processing: Some("checking verified partial-speed closing motion".into()),
                                        waiting_for: Some(if transit_mode { "the range threshold" } else { "a fresh stop after braking" }.into()),
                                        expected_next_step: Some(if transit_mode { "request PageDown at the range threshold" }
                                            else { "request the calibration cleanup stop" }.into()),
                                        progress: Some("three stable closing motion images verified".into()),
                                        confirmed_effect: Some(json!({"effect": "post_delivery_stable_partial_motion",
                                            "observation_sequences": stable[stable.len() - 3..], "request_sequences": wheel_sequences})),
                                        ..Update::default() });
                                    if !transit_mode {
                                        probe.stop_ship("stable_partial_speed");
                                    }
                                }
                            }
                        }
                        if transit_mode && distance <= o.brake_at.unwrap() && probe.lock().brake_time.is_none() {
                            probe.stop_ship("range_threshold");
                        }
                        Ok(())
                    })();
                    if let Err(exc) = attempt {
                        probe.set_blocker(&exc);
                        probe.reject(&exc, Some(snapshot));
                        probe.stop_ship("image_evidence_rejected");
                    }
                } else {
                    let attempt = (|| -> Result<(), String> {
                        let row = probe.valid(snapshot, now)?;
                        if py_eq(&row["speed"], &json!(0)) {
                            result.insert("final_stop_distance".into(), row["distance"].clone());
                            let previous = stopped_target_ranges.last().and_then(Value::as_f64);
                            stopped_target_ranges.push(row["distance"].clone());
                            let distance = row["distance"].as_f64().unwrap();
                            if transit_mode && !(700.0..=800.0).contains(&distance) {
                                return Err("final_range_outside_reduced_speed_acceptance_band".into());
                            }
                            if previous.is_some_and(|p| (distance - p).abs() > 5.0) {
                                return Err("stopped_target_distance_changed".into());
                            }
                        }
                        Ok(())
                    })();
                    if let Err(exc) = attempt {
                        probe.set_blocker(&exc);
                        probe.reject(&exc, Some(snapshot));
                    }
                    let brake_up = probe.lock().brake_records.last().map(|r| r.sequence);
                    let ups: Vec<f64> = parts.dispatcher.as_ref().unwrap().deliveries().into_iter()
                        .filter(|d| d.outcome == "injected" && d.kind == "key_up" && brake_up.is_some() && d.request_sequence == brake_up)
                        .map(|d| d.at).collect();
                    if ups.last().is_some_and(|at| snapshot.acquired_at > *at) && probe.speed_zero(snapshot, now) {
                        stop_images.push(snapshot.sequence);
                    } else {
                        stop_images.clear();
                    }
                }
            }
            let (wheel_requested_at, brake_time, stop_failure, stop_attempts) = {
                let state = probe.lock();
                (state.wheel_requested_at, state.brake_time, state.stop_failure.clone(), state.stop_attempts)
            };
            if wheel_requested_at.is_none() && now >= baseline_deadline {
                probe.set_blocker("baseline_timeout");
                let blocker = probe.lock().blocker.clone().unwrap();
                probe.reject(&blocker, snapshot.as_deref());
                break;
            }
            if let Some(failure) = stop_failure.filter(|_| stop_attempts >= 2) {
                probe.set_blocker(&failure);
                let blocker = probe.lock().blocker.clone().unwrap();
                probe.reject(&blocker, snapshot.as_deref());
                break;
            }
            if let Some(requested_at) = wheel_requested_at && brake_time.is_none() {
                let wheel = probe.lock().wheel_request.first().map(|r| r.sequence);
                let delivered = parts.dispatcher.as_ref().unwrap().deliveries().into_iter()
                    .any(|d| wheel.is_some() && d.request_sequence == wheel);
                if now >= requested_at + 2.0 && !delivered {
                    probe.set_blocker("wheel_delivery_timeout");
                    let blocker = probe.lock().blocker.clone().unwrap();
                    probe.reject(&blocker, snapshot.as_deref());
                    probe.stop_ship("wheel_delivery_timeout");
                }
            }
            let brake_time = probe.lock().brake_time;
            if let Some(brake_time) = brake_time {
                if stop_images.len() >= 2 {
                    result.insert("final_stop_observed".into(), json!(true));
                    break;
                }
                if now >= brake_time + o.stop_seconds {
                    probe.set_blocker("stop_not_freshly_observed");
                    break;
                }
            }
            if let Some(end) = parts.end_reason() && snapshot.is_none() {
                probe.set_blocker(&format!("recognition_ended:{end}"));
                let blocker = probe.lock().blocker.clone().unwrap();
                probe.reject(&blocker, store.latest().as_deref());
                probe.stop_ship("recognition_ended");
                if probe.lock().wheel_requested_at.is_none() {
                    break;
                }
            }
        }
        let (wheel_requested, braked) = {
            let state = probe.lock();
            (state.wheel_requested_at.is_some(), state.brake_time.is_some())
        };
        if wheel_requested && !braked {
            probe.stop_ship("shutdown");
        }
        if probe.canceled_seen.load(Ordering::SeqCst) {
            probe.lock().blocker = Some("cancel_requested".into());
        }
        let (blocker, brake_reason) = {
            let state = probe.lock();
            (state.blocker.clone(), state.brake_reason.clone())
        };
        let blocker = blocker.or_else(|| {
            let final_distance = result["final_stop_distance"].as_f64();
            if stable.len() < 3 || result["final_stop_observed"] != json!(true) {
                Some("partial_throttle_or_stop_unverified".into())
            } else if transit_mode && final_distance.is_none_or(|d| !(700.0..=800.0).contains(&d)) {
                Some("final_range_outside_reduced_speed_acceptance_band".into())
            } else if transit_mode && brake_reason.as_deref() != Some("range_threshold") {
                Some("range_threshold_not_reached".into())
            } else {
                None
            }
        });
        probe.lock().blocker = blocker.clone();
        result.insert("state".into(), json!(if blocker.is_some() { "blocked" } else { "proved" }));
        result.insert("reason".into(), json!(blocker.unwrap_or_else(|| "one_notch_partial_speed_and_stop_observed".into())));
        Ok(())
    })();
    if let Err(exc) = body {
        error = Some(exc.described());
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(exc.described()));
    }
    probe.stop_ship("shutdown");
    let blocker = probe.lock().blocker.clone();
    diagnostic.update_execution(Update { phase: Some("cleanup".into()),
        processing: Some("stopping throttle workers and flushing evidence".into()),
        waiting_for: Some("watchdog, dispatcher, recognition and diagnostic writers to stop".into()),
        expected_next_step: Some("publish the checked throttle outcome".into()), blocker: blocker.or(error.clone()), ..Update::default() });
    watchdog_end.set();
    let watchdog_stopped = match watchdog.take() {
        None => true,
        Some(handle) => {
            let until = monotonic() + 1.0;
            while !handle.is_finished() && monotonic() < until {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let finished = handle.is_finished();
            if finished {
                let _ = handle.join();
            }
            finished
        }
    };
    shutdown.insert("watchdog".into(), json!(watchdog_stopped));
    match parts.dispatcher.clone() {
        Some(dispatcher) => {
            let until = monotonic() + 0.5;
            while parts.backend().pending_requests() > 0 && monotonic() < until {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            match dispatcher.stop(2.0) {
                Ok(stopped) => {
                    shutdown.insert("dispatcher".into(), json!(stopped));
                }
                Err(exc) => {
                    shutdown.insert("dispatcher".into(), json!(false));
                    error.get_or_insert(format!("dispatcher_stop_failure: {exc}"));
                }
            }
            result.insert("deliveries".into(), plain_deliveries(&dispatcher.deliveries()));
            result.insert("dispatcher_error".into(), json!(dispatcher.error()));
        }
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    parts.stop_recognition(&mut shutdown, &mut error);
    if let Some(backend) = &parts.backend {
        backend.cancel("throttle_probe_finished");
        backend.flush_journal();
    }
    shutdown.insert("backend_cancel".into(), json!(true));
    shutdown.insert("input_idle".into(), json!(parts.backend.as_ref()
        .is_none_or(|b| b.pending_requests() == 0 && b.held_keys().is_empty())));
    let (brake_reason, stop_attempts, stop_failure, wheel_request, brake_records, brake_requests, first_rejection, initial) = {
        let state = probe.lock();
        (state.brake_reason.clone(), state.stop_attempts, state.stop_failure.clone(), state.wheel_request.clone(),
         state.brake_records.clone(), state.brake_requests.clone(), state.first_rejection.clone(), state.initial.clone())
    };
    let canceled = probe.canceled_seen.load(Ordering::SeqCst);
    result.insert("brake_requests".into(), brake_requests);
    result.insert("first_rejection".into(), first_rejection.unwrap_or(Value::Null));
    result.insert("brake_reason".into(), json!(brake_reason));
    result.insert("cleanup_attempts".into(), json!(stop_attempts));
    result.insert("cleanup_failure".into(), json!(stop_failure));
    result.insert("cancel_requested".into(), json!(canceled));
    if let Some(failure) = &stop_failure {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(failure));
    }
    let wheel_requested = probe.lock().wheel_requested_at.is_some();
    let undelivered = |result: &mut Map<String, Value>| {
        result.insert("delivery_blocker".into(), json!("control_input_not_delivered"));
        if result["state"] == json!("proved") || result["reason"] == json!("not_started") {
            result.insert("state".into(), json!("blocked"));
            result.insert("reason".into(), json!("control_input_not_delivered"));
        }
    };
    if let Some(dispatcher) = parts.dispatcher.clone().filter(|_| !wheel_request.is_empty() && !brake_records.is_empty()) {
        let deliveries = by_request(dispatcher.deliveries());
        let linked: Vec<_> = wheel_request.iter().chain(brake_records.iter()).map(|r| deliveries.get(&r.sequence)).collect();
        let delivered = linked.len() == 3 && linked.iter().all(|d| d.is_some_and(|d| d.outcome == "injected"));
        if !delivered || !(linked[0].unwrap().at <= linked[1].unwrap().at && linked[1].unwrap().at <= linked[2].unwrap().at) {
            undelivered(&mut result);
        } else if result["state"] == json!("proved") && !motion.iter().any(|r| r["acquired_at"].as_f64().unwrap() > linked[0].unwrap().at
            && r["speed"].as_f64().unwrap() > 0.0
            && r["distance"].as_f64().unwrap() < initial.as_ref().unwrap()["distance"].as_f64().unwrap() - 5.0) {
            result.insert("state".into(), json!("blocked"));
            result.insert("reason".into(), json!("post_delivery_partial_motion_unverified"));
        }
    } else if wheel_requested {
        undelivered(&mut result);
    }
    if canceled {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("cancel_requested"));
    }
    let rows = |rows: &[Map<String, Value>]| Value::Array(rows.iter().cloned().map(Value::Object).collect());
    result.insert("baseline".into(), rows(&baseline));
    result.insert("motion".into(), rows(&motion));
    result.insert("stable_motion_sequences".into(), json!(stable));
    result.insert("stop_observation_sequences".into(), json!(stop_images));
    result.insert("stopped_target_ranges".into(), Value::Array(stopped_target_ranges));
    if result["state"] == json!("proved") {
        let requests: Vec<u64> = wheel_request.iter().chain(brake_records.iter()).map(|r| r.sequence).collect();
        diagnostic.update_execution(Update { phase: Some("cleanup".into()),
            processing: Some("finalizing checked partial motion and stop evidence".into()),
            confirmed_effect: Some(json!({"effect": "post_delivery_partial_motion_and_stop_verified",
                "observation_sequences": stop_images[stop_images.len().saturating_sub(2)..],
                "motion_observation_sequences": stable[stable.len().saturating_sub(3)..], "request_sequences": requests})),
            ..Update::default() });
    }
    let report = diagnostic.close(&shutdown, &Value::Object(result.clone()), error.as_deref(), 2.0).map_err(Exception::runtime)?;
    let complete = report["complete_diagnostics"].as_bool() == Some(true);
    if !complete || !shutdown.values().all(|v| v == &json!(true)) || crate::manual_assist::truthy(result.get("dispatcher_error")) {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("incomplete_diagnostic_evidence"));
    }
    let mut out = Map::new();
    out.insert("run_id".into(), json!(diagnostic.journal.run_id));
    out.insert("complete_diagnostics".into(), json!(complete));
    out.insert("shutdown".into(), Value::Object(shutdown));
    out.extend(result);
    write_json(&diagnostic.directory.join("throttle-probe.json"), &Value::Object(out.clone())).map_err(Exception::runtime)?;
    Ok(out)
}
