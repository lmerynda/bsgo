//! Supervised distance-driven approach to one preselected asteroid and observed stop
//! (`approach_probe.py`).
//!
//! This is a single experiment, not mining readiness. Scene, corridor and heading
//! are supervisor assertions; combat and route clearance remain unrecognized.
//!
//! Deviations: the factories are typed as in `scan_probe`; `HullGuardError` (a `PolicyError`
//! in Python) is the `Hull` arm of `TargetError`; the variables the safety watchdog thread and
//! the input guard share with the run live in one mutex, the result among them. The `main`
//! command line is not ported: the dashboard is the only entry.

use crate::diagnostics::{DiagnosticRun, Settings, write_json};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::{ActionRecord, RecordingInputBackend};
use crate::policy::{ApproachPolicy, Observation, PolicyError};
use crate::pyjson::float;
use crate::recognition::{Recognizer, Source};
use crate::scan_probe::{Parts, by_request, cancel_exists, input_exception, monotonic, number, plain_deliveries,
                        plain_records, reason as context};
use crate::ship::{Dispatcher, DispatcherFactory};
use crate::state::{ObservationContext, Snapshot, SnapshotStore};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Why fresh evidence cannot authorize continuing: `Hull` is Python's `HullGuardError`.
#[derive(Debug, Clone, PartialEq)]
pub enum TargetError {
    Hull(String),
    Policy(String),
}

impl TargetError {
    pub fn message(&self) -> &str {
        match self {
            TargetError::Hull(m) | TargetError::Policy(m) => m,
        }
    }
}

impl From<PolicyError> for TargetError {
    fn from(error: PolicyError) -> Self {
        TargetError::Policy(error.0)
    }
}

fn policy(message: &str) -> TargetError {
    TargetError::Policy(message.into())
}

pub fn speed_zero(snapshot: &Snapshot, now: f64, context: Option<&ObservationContext>, window_id: &str,
                  frame_size: (u32, u32)) -> bool {
    let field = snapshot.fields.get("speed");
    context.is_some_and(|c| snapshot.context() == *c) && snapshot.window_id == window_id && snapshot.frame_size == frame_size
        && snapshot.healthy && 0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 2.0
        && field.is_some_and(|f| f.valid && 0.0 <= now - f.observed_at && now - f.observed_at < 2.0
            && crate::stationary_scan::py_eq(&f.value, &json!(0)))
}

/// `run_approach_probe(...)`'s keyword arguments past the factories, with Python's defaults.
#[derive(Debug, Clone)]
pub struct ApproachProbeOptions {
    pub configuration: Value,
    pub profile: String,
    pub expected_window_id: String,
    pub frame_size: (u32, u32),
    pub clear_corridor_assessed: bool,
    pub aligned_heading_assessed: bool,
    pub safe_stopped_scene_assessed: bool,
    pub scope: String,
    pub brake_at: f64,
    pub launch_clearance: f64,
    pub max_thrust_seconds: Option<f64>,
    pub baseline_seconds: f64,
    pub stop_seconds: f64,
    pub decision_interval: f64,
    pub cancel_file: Option<PathBuf>,
    pub sample_interval: f64,
    pub reduced_transition_at: Option<f64>,
    pub wheel_point: Option<(i64, i64)>,
    pub flight_point_assessed: bool,
}

impl ApproachProbeOptions {
    /// Every supervisor scene assessment given; the rest at Python's defaults.
    pub fn new(configuration: Value, profile: &str, expected_window_id: &str, frame_size: (u32, u32)) -> Self {
        ApproachProbeOptions {
            configuration, profile: profile.into(), expected_window_id: expected_window_id.into(), frame_size,
            clear_corridor_assessed: true, aligned_heading_assessed: true, safe_stopped_scene_assessed: true,
            scope: "native".into(), brake_at: 900.0, launch_clearance: 250.0, max_thrust_seconds: None, baseline_seconds: 4.0,
            stop_seconds: 35.0, decision_interval: 2.0, cancel_file: None, sample_interval: 0.4, reduced_transition_at: None,
            wheel_point: None, flight_point_assessed: false,
        }
    }
}

#[derive(Default)]
struct State {
    result: Map<String, Value>,
    context: Option<ObservationContext>,
    initial: Option<Map<String, Value>>,
    acceleration_at: Option<f64>,
    brake_time: Option<f64>,
    brake_reason: Option<String>,
    blocker: Option<String>,
    acceleration_records: Vec<ActionRecord>,
    brake_records: Vec<ActionRecord>,
    transition_records: Vec<ActionRecord>,
    wheel_records: Vec<ActionRecord>,
    transition_requested_at: Option<f64>,
    wheel_requested_at: Option<f64>,
    transition_speed: Option<f64>,
    stop_attempts: u32,
    stop_failure: Option<String>,
    watchdog_rejection: Option<String>,
}

struct Probe {
    o: ApproachProbeOptions,
    two_regime: bool,
    maximum_image_age: f64,
    cancel_path: Option<PathBuf>,
    diagnostic: Arc<DiagnosticRun>,
    store: Arc<SnapshotStore>,
    policy: Mutex<ApproachPolicy>,
    state: Mutex<State>,
    stop_lock: Mutex<()>,
    cancel_seen: AtomicBool,
    backend: Mutex<Option<Arc<RecordingInputBackend>>>,
    dispatcher: Mutex<Option<Arc<dyn Dispatcher>>>,
}

fn sequences(records: &[ActionRecord]) -> Vec<u64> {
    records.iter().map(|r| r.sequence).collect()
}

impl Probe {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, key: &str, value: Value) {
        self.lock().result.insert(key.into(), value);
    }

    fn set_blocker(&self, reason: &str) {
        let mut state = self.lock();
        if state.blocker.is_none() {
            state.blocker = Some(reason.into());
        }
    }

    fn deliveries(&self) -> Vec<crate::native_input::DeliveryRecord> {
        let dispatcher = self.dispatcher.lock().unwrap().clone();
        dispatcher.map(|d| d.deliveries()).unwrap_or_default()
    }

    fn canceled(&self) -> bool {
        let Some(path) = &self.cancel_path else { return false };
        // A broken cancel channel cannot authorize thrust.
        let requested = cancel_exists(path);
        if requested && !self.cancel_seen.swap(true, Ordering::SeqCst) {
            self.diagnostic.submit(&json!({"event": "approach_cancel_requested", "at": float(monotonic()),
                                           "path": path.display().to_string()}));
        }
        requested
    }

    fn stop_ship(&self, reason: &str) {
        let _guard = self.stop_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(backend) = self.backend.lock().unwrap().clone() else { return };
        let attempt = {
            let mut state = self.lock();
            if state.acceleration_at.is_none() || state.brake_time.is_some() || state.stop_attempts >= 2 {
                return;
            }
            state.stop_attempts += 1;
            state.stop_attempts
        };
        let at = monotonic();
        if let Some(snapshot) = self.store.latest() {
            let mut start = Map::new();
            start.insert("observation_sequence".into(), json!(snapshot.sequence));
            start.insert("acquired_at".into(), float(snapshot.acquired_at));
            start.insert("fresh".into(), json!(0.0 <= at - snapshot.acquired_at && at - snapshot.acquired_at < self.maximum_image_age));
            for name in ["distance", "speed"] {
                let value = snapshot.fields.get(name).filter(|f| f.valid && f.value.is_number() && f.observed_at == snapshot.acquired_at)
                    .map_or(Value::Null, |f| f.value.clone());
                start.insert(name.into(), value);
            }
            self.set("brake_start_observation", Value::Object(start));
        }
        match backend.request_cleanup_stop("PageDown", &format!("approach_{reason}"), None, None) {
            Ok((down, up)) => {
                let blocker = {
                    let mut state = self.lock();
                    state.brake_records = vec![down, up];
                    state.brake_time = Some(at);
                    state.brake_reason = Some(reason.into());
                    let requests = plain_records(&state.brake_records);
                    state.result.insert("brake_requests".into(), requests);
                    state.result.insert("actual_brake_requested_at".into(), float(at));
                    state.watchdog_rejection.clone().or(state.blocker.clone()).or_else(||
                        (!["threshold", "threshold_watchdog", "shutdown"].contains(&reason)).then(|| reason.to_string()))
                };
                self.diagnostic.update_execution(Update { phase: Some("braking".into()),
                    processing: Some("monitoring the requested stop".into()), reason: Some(reason.into()),
                    waiting_for: Some("delivered PageDown and two fresh zero-speed images".into()),
                    expected_next_step: Some("finalize the probe after stop checks or a blocker".into()), blocker,
                    progress: Some("PageDown cleanup stop requested".into()), ..Update::default() });
                self.diagnostic.submit(&json!({"event": "approach_brake_requested", "at": float(at), "reason": reason,
                                               "attempt": attempt}));
            }
            Err(error) => {
                let failure = format!("cleanup_request_failure: {}", input_exception(error).described());
                self.lock().stop_failure = Some(failure.clone());
                self.diagnostic.submit(&json!({"event": "approach_brake_request_failed", "at": float(at),
                                               "reason": failure, "attempt": attempt}));
            }
        }
    }

    fn valid_hull(&self, snapshot: &Snapshot, now: f64, context: Option<&ObservationContext>,
                  initial: Option<&Map<String, Value>>) -> Result<Map<String, Value>, TargetError> {
        if !snapshot.healthy || snapshot.window_id != self.o.expected_window_id || snapshot.frame_size != self.o.frame_size
            || context.is_some_and(|c| snapshot.context() != *c)
            || !(0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < self.maximum_image_age) {
            return Err(TargetError::Hull("Invalid or stale hull capture context".into()));
        }
        let mut hull = Map::new();
        for name in ["hull_current", "hull_max"] {
            match snapshot.fields.get(name) {
                Some(field) if field.valid && number(Some(&field.value)).is_some_and(|v| v > 0.0)
                    && field.observed_at == snapshot.acquired_at
                    && 0.0 <= now - field.observed_at && now - field.observed_at < self.maximum_image_age => {
                    hull.insert(name.into(), field.value.clone());
                }
                _ => return Err(TargetError::Hull(format!("Missing, invalid or stale {name}"))),
            }
        }
        let eq = crate::stationary_scan::py_eq;
        if initial.is_some_and(|i| !eq(&hull["hull_max"], &i["hull_max"])) {
            return Err(TargetError::Hull("Hull maximum changed".into()));
        }
        if !eq(&hull["hull_current"], &hull["hull_max"]) {
            return Err(TargetError::Hull(if initial.is_some() { "Hull loss observed" } else { "Full hull required before approach" }.into()));
        }
        Ok(hull)
    }

    fn valid_target(&self, snapshot: &Snapshot, now: f64) -> Result<(Observation, Map<String, Value>), TargetError> {
        let (context, initial) = {
            let state = self.lock();
            (state.context.clone(), state.initial.clone())
        };
        if snapshot.window_id != self.o.expected_window_id || snapshot.frame_size != self.o.frame_size
            || context.as_ref().is_some_and(|c| snapshot.context() != *c) {
            return Err(policy("Capture window or context changed"));
        }
        let row = self.policy.lock().unwrap().validate(snapshot, now)?;
        let hull = self.valid_hull(snapshot, now, context.as_ref(), initial.as_ref())?;
        let hp = snapshot.fields.get("target_max_hp");
        let Some(hp) = hp.filter(|hp| hp.valid && number(Some(&hp.value)).is_some_and(|v| v > 0.0)
            && 0.0 <= now - hp.observed_at && now - hp.observed_at < self.maximum_image_age) else {
            return Err(policy("Missing or stale target maximum HP"));
        };
        if let Some(initial) = &initial {
            if !crate::stationary_scan::py_eq(&hp.value, &initial["target_max_hp"])
                || initial["target_identity"].as_str() != Some(row.target_identity.as_str()) {
                return Err(policy("Selected target identity or maximum HP changed"));
            }
            let cells = initial["target_portrait"].as_array().cloned().unwrap_or_default();
            let difference: f64 = row.target_portrait.iter().zip(cells.iter())
                .map(|(a, b)| (*a as f64 - b.as_f64().unwrap_or(0.0)).abs()).sum::<f64>() / 144.0;
            if difference > 0.75 {
                return Err(policy("Selected target portrait changed"));
            }
        }
        let mut reading = Map::new();
        reading.insert("sequence".into(), json!(snapshot.sequence));
        reading.insert("acquisition_sequence".into(), json!(snapshot.acquisition_sequence));
        reading.insert("acquired_at".into(), float(snapshot.acquired_at));
        reading.insert("published_at".into(), float(snapshot.published_at));
        reading.insert("distance".into(), float(row.distance));
        reading.insert("speed".into(), float(row.speed));
        reading.insert("target_identity".into(), json!(row.target_identity));
        reading.insert("target_max_hp".into(), hp.value.clone());
        reading.insert("target_portrait".into(), json!(row.target_portrait));
        reading.insert("context".into(), snapshot.context().plain());
        reading.extend(hull);
        Ok((row, reading))
    }

    fn input_guard(&self, record: &ActionRecord) -> bool {
        if self.canceled() {
            return false;
        }
        let now = monotonic();
        let snapshot = self.store.latest();
        let (brake_time, stop_failure) = {
            let state = self.lock();
            (state.brake_time, state.stop_failure.is_some())
        };
        let Some(snapshot) = snapshot.filter(|_| brake_time.is_none() && !stop_failure) else { return false };
        let Ok((row, _)) = self.valid_target(&snapshot, now) else { return false };
        let state = self.lock();
        let (kind, key) = (record.kind.as_str(), record.key.as_deref());
        if key == Some("PageUp") && kind == "key_down" {
            return state.acceleration_at.is_some_and(|at| 0.0 <= now - at && now - at < 1.0) && row.speed == 0.0
                && row.distance >= self.o.brake_at + self.o.launch_clearance && (!self.two_regime || row.distance >= 1550.0);
        }
        if !self.two_regime {
            return false;
        }
        let transition_at = self.o.reduced_transition_at.unwrap();
        if key == Some("PageDown") && kind == "key_down" {
            return state.transition_requested_at.is_some_and(|at| 0.0 <= now - at && now - at < 2.0)
                && state.transition_records.first().is_none_or(|r| record.sequence == r.sequence)
                && 800.0 < row.distance && row.distance <= transition_at && row.speed > 5.0;
        }
        if kind == "mouse_wheel" {
            if state.wheel_requested_at.is_none_or(|at| !(0.0 <= now - at && now - at < 2.0)) || record.wheel_steps != Some(1)
                || state.wheel_records.first().is_some_and(|r| record.sequence != r.sequence)
                || !(800.0 < row.distance && row.distance <= transition_at) {
                return false;
            }
            let transition = state.transition_records.clone();
            drop(state);
            let deliveries = by_request(self.deliveries());
            let linked: Vec<_> = transition.iter().map(|r| deliveries.get(&r.sequence)).collect();
            return linked.len() == 2 && linked.iter().all(|d| d.is_some_and(|d| d.outcome == "injected"))
                && linked[0].unwrap().at <= linked[1].unwrap().at;
        }
        false
    }

    fn request_reduced_transition(&self, row: &Observation, snapshot: &Snapshot) -> Result<(), Exception> {
        let _guard = self.stop_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let state = self.lock();
            if !self.two_regime || state.transition_requested_at.is_some() || state.brake_time.is_some() {
                return Ok(());
            }
        }
        if self.canceled() {
            return Ok(());
        }
        if !(800.0 < row.distance && row.distance <= self.o.reduced_transition_at.unwrap()) || row.speed <= 5.0 {
            return Ok(());
        }
        {
            let mut state = self.lock();
            state.transition_requested_at = Some(monotonic());
            state.transition_speed = Some(row.speed);
            state.result.insert("transition_observation".into(), json!({"sequence": snapshot.sequence,
                "acquired_at": float(row.acquired_at), "distance": float(row.distance), "speed": float(row.speed)}));
        }
        let backend = self.backend.lock().unwrap().clone().expect("backend");
        let (down, up) = backend.press_key("PageDown", &context("supervised_reduce_from_full_thrust")).map_err(input_exception)?;
        {
            let mut state = self.lock();
            state.transition_records = vec![down, up];
            let requests = plain_records(&state.transition_records);
            state.result.insert("transition_requests".into(), requests);
            state.wheel_requested_at = Some(monotonic());
        }
        let (x, y) = self.o.wheel_point.unwrap();
        let wheel = backend.wheel_mouse(x, y, 1, &context("supervised_one_notch_after_idle")).map_err(input_exception)?;
        let transition_sequences = {
            let mut state = self.lock();
            state.wheel_records = vec![wheel.clone()];
            let requests = plain_records(&state.wheel_records);
            state.result.insert("wheel_requests".into(), requests);
            sequences(&state.transition_records)
        };
        self.diagnostic.update_execution(Update { phase: Some("reducing".into()),
            processing: Some("checking idle then one wheel delivery".into()),
            waiting_for: Some("post-wheel deceleration and three closing images near speed 5".into()),
            expected_next_step: Some("continue slowly if the reduced regime is verified".into()), ..Update::default() });
        self.diagnostic.submit(&json!({"event": "approach_reduced_transition_requested", "observation_sequence": snapshot.sequence,
            "transition_sequences": transition_sequences, "wheel_sequence": wheel.sequence}));
        Ok(())
    }

    fn watchdog_run(&self, stop: &crate::sync::Event) {
        while !stop.wait(Some(0.05)) {
            if self.canceled() {
                self.stop_ship("cancel_requested");
                continue;
            }
            let (acceleration_at, brake_time, wheel_requested_at, wheel) = {
                let state = self.lock();
                (state.acceleration_at, state.brake_time, state.wheel_requested_at, state.wheel_records.first().map(|r| r.sequence))
            };
            let Some(acceleration_at) = acceleration_at.filter(|_| brake_time.is_none()) else { continue };
            let now = monotonic();
            let snapshot = self.store.latest();
            let Some(snapshot) = snapshot.filter(|s| now - s.acquired_at < self.maximum_image_age) else {
                self.stop_ship("stale_image_watchdog");
                continue;
            };
            let row = match self.valid_target(&snapshot, now) {
                Ok((row, _)) => row,
                Err(exc) => {
                    self.lock().watchdog_rejection = Some(exc.message().into());
                    self.stop_ship(if matches!(exc, TargetError::Hull(_)) { "hull_guard" } else { "invalid_image_watchdog" });
                    continue;
                }
            };
            if row.distance <= self.o.brake_at {
                self.stop_ship("threshold_watchdog");
            } else if self.two_regime && wheel_requested_at.is_some_and(|at| now - at >= 2.0) {
                let deliveries = by_request(self.deliveries());
                if wheel.is_none_or(|w| deliveries.get(&w).is_none_or(|d| d.outcome != "injected")) {
                    self.lock().watchdog_rejection = Some("Reduced-throttle wheel delivery missing or rejected".into());
                    self.stop_ship("transition_delivery_watchdog");
                }
            } else if self.o.max_thrust_seconds.is_some_and(|limit| now >= acceleration_at + limit) {
                self.stop_ship("thrust_limit");
            }
        }
    }
}

/// How one pass of the run loop ends.
enum Step {
    Next,
    Break,
}

/// Injectable supervised probe with an independent PageDown watchdog.
pub fn run_approach_probe<S, F, R>(output: &Path, source_factory: F, recognizer_factory: R,
                                   dispatcher_factory: &DispatcherFactory, options: ApproachProbeOptions)
    -> Result<Map<String, Value>, Exception>
where S: Source + 'static, F: FnOnce() -> Result<S, Exception>, R: FnOnce() -> Result<Recognizer<S::Item>, Exception> {
    let o = options;
    if !(o.clear_corridor_assessed && o.aligned_heading_assessed && o.safe_stopped_scene_assessed) {
        return Err(Exception::value("fresh_supervisor_scene_assessments_required"));
    }
    if o.scope != "native" && o.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    if o.cancel_file.as_ref().is_some_and(|p| p.to_string_lossy().trim().is_empty()) {
        return Err(Exception::value("cancel_file"));
    }
    let cancel_path = o.cancel_file.as_deref().map(crate::scan_probe::resolve);
    if o.max_thrust_seconds.is_some_and(|m| !m.is_finite() || !(0.1..=180.0).contains(&m)) {
        return Err(Exception::value("max_thrust_seconds"));
    }
    for (name, value, low, high) in [("brake_at", o.brake_at, 600.0, 1400.0), ("launch_clearance", o.launch_clearance, 75.0, 250.0),
                                     ("baseline_seconds", o.baseline_seconds, 0.1, 30.0), ("stop_seconds", o.stop_seconds, 0.1, 45.0),
                                     ("decision_interval", o.decision_interval, 0.01, 10.0),
                                     ("sample_interval", o.sample_interval, 0.01, 10.0)] {
        if !value.is_finite() || !(low <= value && value <= high) {
            return Err(Exception::value(name));
        }
    }
    let two_regime = o.reduced_transition_at.is_some();
    if two_regime && (o.reduced_transition_at != Some(1300.0) || o.brake_at != 800.0 || o.sample_interval != 5.0
        || o.max_thrust_seconds.is_some() || !o.flight_point_assessed
        || o.wheel_point.is_none_or(|(x, y)| !(0 <= x && x < o.frame_size.0 as i64 && 0 <= y && y < o.frame_size.1 as i64))) {
        return Err(Exception::value("two_regime_requires_1300_to_800_uncapped_assessed_wheel_point"));
    }
    let maximum_image_age = (o.sample_interval + 2.0).max(2.0);
    let approach_policy = ApproachPolicy::new(o.brake_at, o.launch_clearance, 44.0, maximum_image_age, 4.0, 30.0,
                                              (o.sample_interval + 2.0).max(4.0)).map_err(|e| Exception::new("PolicyError", e.0))?;
    let frame_budget = o.max_thrust_seconds.map(|m| 256u64.max(((o.baseline_seconds + m + o.stop_seconds + 8.0) / o.sample_interval).ceil() as u64));
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    let optional = |v: Option<f64>| v.map_or(Value::Null, float);
    for (k, v) in [("supervisor_assumptions", json!({"clear_corridor": true, "aligned_heading": true, "safe_stopped_scene": true})),
                   ("brake_at", float(o.brake_at)), ("launch_clearance", float(o.launch_clearance)),
                   ("max_thrust_seconds", optional(o.max_thrust_seconds)), ("sample_interval", float(o.sample_interval)),
                   ("maximum_image_age", float(maximum_image_age)), ("baseline_seconds", float(o.baseline_seconds)),
                   ("stop_seconds", float(o.stop_seconds)), ("gun_optimal_range", json!(760)), ("gun_max_range", json!(800)),
                   ("two_regime", json!(two_regime)), ("reduced_transition_at", optional(o.reduced_transition_at)),
                   ("wheel_point", if two_regime { json!(o.wheel_point.map(|(x, y)| [x, y])) } else { Value::Null }),
                   ("flight_point_assessed", if two_regime { json!(o.flight_point_assessed) } else { Value::Null }),
                   ("reduced_speed_target", if two_regime { json!(5.0) } else { Value::Null }),
                   ("final_range_acceptance", if two_regime { json!([700, 800]) } else { Value::Null }),
                   ("cancel_file", json!(cancel_path.as_ref().map(|p| p.display().to_string()))),
                   ("mission_started", json!(false))] {
        configuration.insert(k.into(), v);
    }
    let diagnostic = DiagnosticRun::new(output, &format!("{}_supervised_approach_probe", o.scope), &Value::Object(configuration),
        Settings { frame_capacity: 32, max_frames: frame_budget, ..Settings::default() }).map_err(Exception::runtime)?;
    let store = Arc::new(SnapshotStore::new(256).expect("capacity"));
    let mut result = Map::new();
    let reduced_target = if two_regime { json!(5.0) } else { Value::Null };
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("mining_ready", json!(false)),
                   ("baseline", json!([])), ("motion", json!([])), ("stop_observation_sequences", json!([])),
                   ("acceleration_requests", json!([])), ("brake_requests", json!([])), ("deliveries", json!([])),
                   ("post_acceleration_motion_sequences", json!([])), ("final_stop_observed", json!(false)),
                   ("braking_observations", json!([])), ("brake_start_observation", Value::Null),
                   ("final_stop_distance", Value::Null), ("observed_braking_distance", Value::Null),
                   ("transition_requests", json!([])), ("wheel_requests", json!([])), ("transition_observation", Value::Null),
                   ("deceleration_observed", json!(false)), ("reduced_speed_sequences", json!([])),
                   ("two_regime", json!(two_regime)), ("reduced_speed_target", reduced_target),
                   ("final_stop_range_observations", json!([])), ("cancel_requested", json!(false)),
                   ("unverified", json!(["combat_detection", "exclusive_input_ownership", "scan_result", "resources", "mining",
                                         "inventory"]))] {
        result.insert(k.into(), v);
    }
    let probe = Arc::new(Probe { o: o.clone(), two_regime, maximum_image_age, cancel_path, diagnostic: diagnostic.clone(),
        store: store.clone(), policy: Mutex::new(approach_policy), state: Mutex::new(State { result, ..State::default() }),
        stop_lock: Mutex::new(()), cancel_seen: AtomicBool::new(false), backend: Mutex::new(None), dispatcher: Mutex::new(None) });
    let mut parts: Parts<S> = Parts::default();
    let watchdog_stop = Arc::new(crate::sync::Event::new());
    let mut watchdog: Option<std::thread::JoinHandle<()>> = None;
    let started = monotonic();
    let mut baseline: Vec<Map<String, Value>> = Vec::new();
    let mut motion: Vec<Map<String, Value>> = Vec::new();
    let mut stop_images: Vec<u64> = Vec::new();
    let mut braking_observations: Vec<Map<String, Value>> = Vec::new();
    let mut reduced_speed_sequences: Vec<u64> = Vec::new();
    let mut previous: Option<Observation> = None;
    let mut observed_sequence = 0u64;
    let mut previous_acquisition_sequence = -1i64;
    let mut post_delivery_zero_samples = 0u32;
    let mut deceleration_observed = false;
    let mut post_wheel_full_samples = 0u32;
    let mut previous_post_wheel_speed: Option<f64> = None;
    let mut shutdown = Map::new();
    let mut error: Option<String> = None;
    let number_at = |row: &Map<String, Value>, key: &str| row[key].as_f64().unwrap();

    let body = (|| -> Result<(), Exception> {
        if probe.canceled() {
            return Err(Exception::runtime("cancel_requested_before_input"));
        }
        let source = source_factory()?;
        let recognizer = recognizer_factory()?;
        let guard_probe = probe.clone();
        parts.start(&diagnostic, &store, &format!("approach-{}", diagnostic.journal.run_id), &o.profile, o.frame_size, source,
                    recognizer, Arc::new(move |record: &ActionRecord| guard_probe.input_guard(record)))?;
        *probe.backend.lock().unwrap() = parts.backend.clone();
        diagnostic.update_execution(Update { phase: Some("baseline".into()),
            processing: Some("checking selected target and full hull".into()),
            waiting_for: Some("two fresh stopped images of the same selected target".into()),
            expected_next_step: Some("request PageUp only if the baseline and launch clearance pass".into()), ..Update::default() });
        parts.start_worker()?;
        let baseline_deadline = started + o.baseline_seconds;
        let overall_deadline = o.max_thrust_seconds.map(|m| started + o.baseline_seconds + m + o.stop_seconds + 2.0);
        let mut timed_out = true;
        while overall_deadline.is_none_or(|d| monotonic() < d) {
            if probe.canceled() {
                if probe.lock().acceleration_at.is_none() {
                    probe.lock().blocker = Some("cancel_requested_before_input".into());
                    timed_out = false;
                    break;
                }
                probe.stop_ship("cancel_requested");
            }
            let snapshot = store.wait_for_sequence(observed_sequence, 0.025).map_err(|e| Exception::value(e.0))?;
            let now = monotonic();
            if let Some(snapshot) = &snapshot {
                // A failed capture republishes the last acquisition; name its
                // cause (for example the game losing focus) rather than the gap.
                let capture_failure = snapshot.reason.clone().filter(|r| !snapshot.healthy && !r.is_empty());
                if snapshot.sequence != observed_sequence + 1 {
                    probe.set_blocker(capture_failure.as_deref().unwrap_or("uninspected_observation_sequence"));
                    probe.stop_ship("observation_gap");
                }
                if snapshot.acquisition_sequence as i64 <= previous_acquisition_sequence {
                    probe.set_blocker(capture_failure.as_deref().unwrap_or("repeated_or_reordered_acquisition"));
                    probe.stop_ship("acquisition_gap");
                }
                observed_sequence = snapshot.sequence;
                previous_acquisition_sequence = snapshot.acquisition_sequence as i64;
                let (accelerating, brake_time, blocked) = {
                    let state = probe.lock();
                    (state.acceleration_at.is_some(), state.brake_time, state.blocker.is_some())
                };
                if blocked && !accelerating {
                    timed_out = false;
                    break;
                }
                if !accelerating {
                    let step = (|| -> Result<Result<Step, TargetError>, Exception> {
                        let (row, reading) = match probe.valid_target(snapshot, now) {
                            Ok(found) => found,
                            Err(exc) => return Ok(Err(exc)),
                        };
                        if row.speed != 0.0 {
                            return Ok(Err(policy("Stopped baseline required")));
                        }
                        let initial = probe.lock().initial.clone();
                        match initial {
                            None => {
                                let mut state = probe.lock();
                                state.context = Some(snapshot.context());
                                state.initial = Some(reading.clone());
                            }
                            Some(initial) if (row.distance - initial["distance"].as_f64().unwrap()).abs() > 5.0 => {
                                return Ok(Err(policy("Stopped baseline distance changed")));
                            }
                            _ => {}
                        }
                        baseline.push(reading);
                        if baseline.len() < 2 {
                            return Ok(Ok(Step::Next));
                        }
                        if probe.canceled() {
                            probe.lock().blocker = Some("cancel_requested_before_input".into());
                            return Ok(Ok(Step::Break));
                        }
                        if two_regime && row.distance < 1550.0 {
                            return Ok(Err(policy("Two-regime full-speed launch requires at least 1550 m")));
                        }
                        match probe.policy.lock().unwrap().decide(snapshot, now) {
                            Ok("accelerate") => {}
                            Ok(_) => return Ok(Err(policy("Initial policy did not authorize acceleration"))),
                            Err(exc) => return Ok(Err(exc.into())),
                        }
                        let dispatcher = parts.start_dispatcher(&diagnostic, dispatcher_factory)?;
                        *probe.dispatcher.lock().unwrap() = Some(dispatcher);
                        let at = monotonic();
                        probe.lock().acceleration_at = Some(at);
                        let (watched, stop) = (probe.clone(), watchdog_stop.clone());
                        watchdog = Some(std::thread::Builder::new().name("approach-safety-watchdog".into())
                            .spawn(move || watched.watchdog_run(&stop)).map_err(|e| Exception::runtime(e.to_string()))?);
                        let (down, up) = parts.backend().press_key("PageUp", &context("supervised_approach_accelerate"))
                            .map_err(input_exception)?;
                        {
                            let mut state = probe.lock();
                            state.acceleration_records = vec![down, up];
                            let requests = plain_records(&state.acceleration_records);
                            state.result.insert("acceleration_requests".into(), requests);
                        }
                        diagnostic.update_execution(Update { phase: Some("cruising".into()),
                            processing: Some("checking distance, speed, target continuity and full hull".into()),
                            waiting_for: Some("PageUp delivery and closing motion in fresh images".into()),
                            expected_next_step: Some("reduce at 1300 m if using two regimes; otherwise brake at the configured threshold".into()),
                            progress: Some("PageUp acceleration requested".into()), ..Update::default() });
                        diagnostic.submit(&json!({"event": "approach_acceleration_requested", "at": float(at),
                            "baseline_sequences": baseline.iter().map(|r| r["sequence"].clone()).collect::<Vec<_>>()}));
                        Ok(Ok(Step::Next))
                    })()?;
                    match step {
                        Ok(Step::Next) => {}
                        Ok(Step::Break) => {
                            timed_out = false;
                            break;
                        }
                        Err(exc) => {
                            probe.set_blocker(exc.message());
                            diagnostic.update_execution(Update { phase: Some("blocked".into()), reason: Some(exc.message().into()),
                                blocker: Some(exc.message().into()), ..Update::default() });
                            timed_out = false;
                            break;
                        }
                    }
                } else if brake_time.is_none() && !blocked {
                    let step = (|| -> Result<Result<(), TargetError>, Exception> {
                        let (row, reading) = match probe.valid_target(snapshot, now) {
                            Ok(found) => found,
                            Err(exc) => return Ok(Err(exc)),
                        };
                        if let Some(previous) = &previous {
                            let dt = row.acquired_at - previous.acquired_at;
                            if dt <= 0.0 || (row.distance - previous.distance).abs() > 44.0 * dt + 30.0 {
                                return Ok(Err(policy("Impossible high-rate distance change")));
                            }
                            if row.distance > previous.distance + 3.0 {
                                return Ok(Err(policy("Target is not closing")));
                            }
                        }
                        previous = Some(row.clone());
                        motion.push(reading);
                        let (acceleration, transition_requested_at, transition, wheel, transition_speed, initial) = {
                            let state = probe.lock();
                            (state.acceleration_records.clone(), state.transition_requested_at, state.transition_records.clone(),
                             state.wheel_records.clone(), state.transition_speed, state.initial.clone().unwrap())
                        };
                        let initial_distance = initial["distance"].as_f64().unwrap();
                        let deliveries = probe.deliveries();
                        let acceleration_up = acceleration.last().map(|r| r.sequence);
                        let ups: Vec<f64> = deliveries.iter().filter(|d| d.outcome == "injected" && d.kind == "key_up"
                            && acceleration_up.is_some() && d.request_sequence == acceleration_up).map(|d| d.at).collect();
                        if transition_requested_at.is_none() && ups.last().is_some_and(|at| row.acquired_at > *at) {
                            if row.speed > 0.0 && row.distance < initial_distance - 5.0 {
                                diagnostic.update_execution(Update { phase: Some("cruising".into()),
                                    processing: Some("checking closing motion, target continuity and full hull".into()),
                                    waiting_for: Some(if two_regime { "the 1300 m reduction threshold" } else { "the configured braking distance" }.into()),
                                    expected_next_step: Some(if two_regime { "request the guarded reduction" }
                                        else { "request PageDown at the braking threshold" }.into()),
                                    progress: Some(format!("closing motion observed in image {}", snapshot.sequence)),
                                    confirmed_effect: Some(json!({"effect": "post_delivery_closing_motion_image",
                                        "observation_sequences": [snapshot.sequence], "request_sequences": sequences(&acceleration)})),
                                    ..Update::default() });
                            }
                            post_delivery_zero_samples = if row.speed == 0.0 { post_delivery_zero_samples + 1 } else { 0 };
                            if post_delivery_zero_samples >= 2 {
                                return Ok(Err(policy("Acceleration not observed in two fresh images")));
                            }
                        }
                        if two_regime && transition_requested_at.is_some() {
                            let indexed = by_request(deliveries.clone());
                            let linked: Vec<_> = transition.iter().chain(wheel.iter()).map(|r| indexed.get(&r.sequence)).collect();
                            if linked.iter().any(|d| d.is_some_and(|d| d.outcome != "injected")) {
                                return Ok(Err(policy("Reduced-throttle transition input not delivered")));
                            }
                            let wheel_up = if linked.len() == 3 { linked[2] } else { None };
                            if let Some(wheel_up) = wheel_up.filter(|w| row.acquired_at > w.at) {
                                let transition_speed = transition_speed.unwrap();
                                let reference = previous_post_wheel_speed.unwrap_or(transition_speed);
                                if row.speed > reference + 0.3 {
                                    return Ok(Err(policy("Speed increased after reduced-throttle transition")));
                                }
                                previous_post_wheel_speed = Some(row.speed);
                                let observed = probe.lock().result.get("observed_reduced_speed").is_some_and(|v| !v.is_null());
                                if observed && !(4.7..=5.3).contains(&row.speed) {
                                    return Ok(Err(policy("Observed reduced-speed regime changed")));
                                }
                                post_wheel_full_samples = if row.speed >= 32.9 { post_wheel_full_samples + 1 } else { 0 };
                                if post_wheel_full_samples >= 2 {
                                    return Ok(Err(policy("Full speed persisted after wheel delivery")));
                                }
                                if row.speed <= transition_speed - 0.5 {
                                    deceleration_observed = true;
                                    probe.set("deceleration_observed", json!(true));
                                }
                                if row.speed >= 32.9 && deceleration_observed {
                                    return Ok(Err(policy("Full speed returned after reduced-throttle transition")));
                                }
                                if row.speed == 0.0 {
                                    reduced_speed_sequences.clear();
                                    let zeros = motion.iter().filter(|r| number_at(r, "acquired_at") > wheel_up.at
                                        && number_at(r, "speed") == 0.0).count();
                                    if zeros >= 2 {
                                        return Ok(Err(policy("Reduced throttle did not sustain motion")));
                                    }
                                } else if (4.7..=5.3).contains(&row.speed) {
                                    if motion.len() >= 2 && row.distance >= number_at(&motion[motion.len() - 2], "distance") - 3.0 {
                                        return Ok(Err(policy("Reduced-speed target is not closing")));
                                    }
                                    reduced_speed_sequences.push(snapshot.sequence);
                                } else {
                                    reduced_speed_sequences.clear();
                                }
                                if reduced_speed_sequences.len() >= 3 {
                                    probe.set("observed_reduced_speed", float(row.speed));
                                    diagnostic.update_execution(Update { phase: Some("slow_approach".into()),
                                        processing: Some("checking the verified reduced-speed regime".into()),
                                        waiting_for: Some("the configured braking distance in a fresh image".into()),
                                        expected_next_step: Some("request PageDown at the braking threshold".into()),
                                        progress: Some("three closing reduced-speed images observed".into()),
                                        confirmed_effect: Some(json!({"effect": "post_wheel_reduced_speed_regime_verified",
                                            "observation_sequences": reduced_speed_sequences[reduced_speed_sequences.len() - 3..],
                                            "request_sequences": sequences(&transition).into_iter().chain(sequences(&wheel)).collect::<Vec<_>>()})),
                                        ..Update::default() });
                                }
                            }
                        }
                        if row.distance <= o.brake_at {
                            match probe.policy.lock().unwrap().decide(snapshot, now) {
                                Ok("brake") => {}
                                Ok(_) => return Ok(Err(policy("Policy did not request threshold brake"))),
                                Err(exc) => return Ok(Err(exc.into())),
                            }
                            probe.stop_ship("threshold");
                        } else if two_regime && transition_requested_at.is_none() && row.distance <= o.reduced_transition_at.unwrap() {
                            probe.request_reduced_transition(&row, snapshot)?;
                        } else {
                            let last = probe.policy.lock().unwrap().last.clone();
                            if let Some(last) = last && (o.sample_interval >= o.decision_interval
                                || row.acquired_at - last.acquired_at >= o.decision_interval) {
                                match probe.policy.lock().unwrap().decide(snapshot, now) {
                                    Ok("brake") => probe.stop_ship("threshold"),
                                    Ok(_) => {}
                                    Err(exc) => return Ok(Err(exc.into())),
                                }
                            }
                        }
                        Ok(Ok(()))
                    })()?;
                    if let Err(exc) = step {
                        probe.set_blocker(exc.message());
                        diagnostic.update_execution(Update { reason: Some(exc.message().into()), blocker: Some(exc.message().into()),
                                                             ..Update::default() });
                        probe.stop_ship(if matches!(exc, TargetError::Hull(_)) { "hull_guard" } else { "image_evidence_rejected" });
                    }
                } else {
                    match probe.valid_target(snapshot, now) {
                        Ok((_, reading)) => {
                            if number_at(&reading, "speed") == 0.0 {
                                probe.set("final_stop_distance", reading["distance"].clone());
                            }
                            braking_observations.push(reading);
                        }
                        Err(exc) => {
                            probe.set_blocker(exc.message());
                            diagnostic.update_execution(Update { phase: Some("braking".into()), reason: Some(exc.message().into()),
                                blocker: Some(exc.message().into()),
                                waiting_for: Some("fresh stop evidence; rejected target or hull remains blocked".into()),
                                ..Update::default() });
                            diagnostic.submit(&json!({"event": if matches!(exc, TargetError::Hull(_)) { "approach_braking_hull_rejected" }
                                else { "approach_braking_target_rejected" }, "observation_sequence": snapshot.sequence,
                                "acquisition_sequence": snapshot.acquisition_sequence, "reason": exc.message(), "at": float(now)}));
                        }
                    }
                    let (brake_up, context) = {
                        let state = probe.lock();
                        (state.brake_records.last().map(|r| r.sequence), state.context.clone())
                    };
                    let ups: Vec<f64> = probe.deliveries().into_iter().filter(|d| d.outcome == "injected" && d.kind == "key_up"
                        && brake_up.is_some() && d.request_sequence == brake_up).map(|d| d.at).collect();
                    if ups.last().is_some_and(|at| snapshot.acquired_at > *at)
                        && speed_zero(snapshot, now, context.as_ref(), &o.expected_window_id, o.frame_size)
                        && stop_images.last().is_none_or(|last| snapshot.sequence > *last) {
                        stop_images.push(snapshot.sequence);
                    } else {
                        stop_images.clear();
                    }
                }
            }
            let (acceleration_at, brake_time) = {
                let state = probe.lock();
                (state.acceleration_at, state.brake_time)
            };
            if acceleration_at.is_none() && now >= baseline_deadline {
                probe.set_blocker("baseline_timeout");
                timed_out = false;
                break;
            }
            if let (Some(limit), Some(at), None) = (o.max_thrust_seconds, acceleration_at, brake_time)
                && now >= at + limit {
                probe.stop_ship("thrust_limit");
            }
            let brake_time = probe.lock().brake_time;
            if let Some(brake_time) = brake_time {
                if stop_images.len() >= 2 {
                    probe.set("final_stop_observed", json!(true));
                    timed_out = false;
                    break;
                }
                if now >= brake_time + o.stop_seconds {
                    probe.set_blocker("stop_not_freshly_observed");
                    timed_out = false;
                    break;
                }
            }
            if let Some(end) = parts.end_reason() && snapshot.is_none() {
                probe.set_blocker(&format!("recognition_ended:{end}"));
                probe.stop_ship("recognition_ended");
                if probe.lock().brake_time.is_none() {
                    timed_out = false;
                    break;
                }
            }
        }
        if timed_out {
            probe.set_blocker("approach_probe_timeout");
        }
        let (accelerating, braked) = {
            let state = probe.lock();
            (state.acceleration_at.is_some(), state.brake_time.is_some())
        };
        if accelerating && !braked {
            probe.stop_ship("shutdown");
        }
        let mut state = probe.lock();
        if probe.cancel_seen.load(Ordering::SeqCst) {
            state.blocker = Some("cancel_requested".into());
        }
        if state.blocker.is_none() && state.watchdog_rejection.is_some() {
            state.blocker = state.watchdog_rejection.clone();
        }
        if two_regime && stop_images.len() >= 2 {
            let stop_set = &stop_images[stop_images.len() - 2..];
            let stops: Vec<Value> = braking_observations.iter()
                .filter(|r| stop_set.contains(&r["sequence"].as_u64().unwrap()) && number_at(r, "speed") == 0.0)
                .map(|r| json!({"sequence": r["sequence"], "distance": r["distance"], "speed": r["speed"], "acquired_at": r["acquired_at"]}))
                .collect();
            state.result.insert("final_stop_range_observations".into(), Value::Array(stops));
        }
        if state.blocker.is_none() {
            let initial_distance = state.initial.as_ref().map(|i| number_at(i, "distance"));
            let closest = motion.iter().map(|r| number_at(r, "distance")).fold(f64::INFINITY, f64::min);
            state.blocker = if !matches!(state.brake_reason.as_deref(), Some("threshold" | "threshold_watchdog")) {
                Some("thrust_limit_before_brake_threshold".into())
            } else if state.result["final_stop_observed"] != json!(true) {
                Some("stop_not_freshly_observed".into())
            } else if !motion.iter().any(|r| number_at(r, "speed") > 0.0) {
                Some("motion_not_freshly_observed".into())
            } else if initial_distance.is_none_or(|i| motion.is_empty() || closest >= i - 5.0) {
                Some("distance_closure_not_observed".into())
            } else if two_regime && (!deceleration_observed || reduced_speed_sequences.len() < 3) {
                Some("reduced_speed_regime_not_freshly_observed".into())
            } else if two_regime {
                let stops = state.result["final_stop_range_observations"].as_array().cloned().unwrap_or_default();
                if stops.len() != 2 || stops.iter().any(|r| !(700.0..=800.0).contains(&r["distance"].as_f64().unwrap())) {
                    Some("final_range_outside_reduced_speed_acceptance_band".into())
                } else if (stops[1]["distance"].as_f64().unwrap() - stops[0]["distance"].as_f64().unwrap()).abs() > 5.0 {
                    Some("stopped_distance_changed".into())
                } else {
                    None
                }
            } else {
                None
            };
        }
        let blocker = state.blocker.clone();
        state.result.insert("state".into(), json!(if blocker.is_some() { "blocked" } else { "proved" }));
        state.result.insert("reason".into(), json!(blocker.unwrap_or_else(|| "approach_and_stop_image_observed".into())));
        Ok(())
    })();
    if let Err(exc) = body {
        error = Some(exc.described());
        probe.set("state", json!("blocked"));
        probe.set("reason", json!(exc.described()));
    }
    probe.stop_ship("shutdown");
    let cleanup_blocker = {
        let state = probe.lock();
        state.blocker.clone().or(error.clone()).or(state.watchdog_rejection.clone())
    };
    diagnostic.update_execution(Update { phase: Some("cleanup".into()),
        processing: Some("stopping probe workers and flushing evidence".into()),
        waiting_for: Some("watchdog, dispatcher, recognition and diagnostic writers to stop".into()),
        expected_next_step: Some("publish the final checked probe outcome".into()), blocker: cleanup_blocker, ..Update::default() });
    watchdog_stop.set();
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
                    error.get_or_insert(format!("dispatcher_stop_failure: {}", exc.described()));
                }
            }
            probe.set("deliveries", plain_deliveries(&dispatcher.deliveries()));
            probe.set("dispatcher_error", json!(dispatcher.error()));
        }
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    parts.stop_recognition(&mut shutdown, &mut error);
    if let Some(backend) = &parts.backend {
        backend.cancel("approach_probe_finished");
        backend.flush_journal();
    }
    shutdown.insert("input_idle".into(), json!(parts.backend.as_ref()
        .is_none_or(|b| b.pending_requests() == 0 && b.held_keys().is_empty())));
    let cancel_seen = probe.cancel_seen.load(Ordering::SeqCst);
    let mut state = probe.lock();
    let (brake_reason, attempts, failure, rejection) = (state.brake_reason.clone(), state.stop_attempts, state.stop_failure.clone(),
                                                        state.watchdog_rejection.clone());
    state.result.insert("brake_reason".into(), json!(brake_reason));
    state.result.insert("cleanup_attempts".into(), json!(attempts));
    state.result.insert("cleanup_failure".into(), json!(failure));
    state.result.insert("watchdog_rejection".into(), json!(rejection));
    state.result.insert("cancel_requested".into(), json!(cancel_seen));
    if let Some(failure) = &failure {
        state.result.insert("state".into(), json!("blocked"));
        state.result.insert("reason".into(), json!(failure));
        error.get_or_insert(failure.clone());
    }
    let blocked = |result: &mut Map<String, Value>, reason: &str| {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(reason));
    };
    let dispatcher = parts.dispatcher.clone();
    if let Some(dispatcher) = dispatcher.filter(|_| !state.acceleration_records.is_empty() && !state.brake_records.is_empty()) {
        let deliveries = by_request(dispatcher.deliveries());
        let requested: Vec<&ActionRecord> = state.acceleration_records.iter().chain(state.transition_records.iter())
            .chain(state.wheel_records.iter()).chain(state.brake_records.iter()).collect();
        let linked: Vec<_> = requested.iter().map(|r| deliveries.get(&r.sequence)).collect();
        let expected_count = if two_regime { 7 } else { 4 };
        if linked.len() != expected_count || linked.iter().any(|d| d.is_none_or(|d| d.outcome != "injected")) {
            blocked(&mut state.result, "control_input_not_delivered");
        } else {
            let linked: Vec<_> = linked.into_iter().map(Option::unwrap).collect();
            if linked.windows(2).any(|pair| pair[0].at > pair[1].at) {
                blocked(&mut state.result, "control_delivery_order_invalid");
            } else {
                state.result.insert("actual_brake_delivered_at".into(), float(linked[linked.len() - 2].at));
                if two_regime {
                    state.result.insert("actual_transition_idle_delivered_at".into(), float(linked[3].at));
                    state.result.insert("actual_wheel_delivered_at".into(), float(linked[4].at));
                }
                let initial_distance = state.initial.as_ref().map(|i| number_at(i, "distance"));
                let post: Vec<Value> = motion.iter().filter(|r| number_at(r, "acquired_at") > linked[1].at && number_at(r, "speed") > 0.0
                    && initial_distance.is_some_and(|i| number_at(r, "distance") < i - 5.0)).map(|r| r["sequence"].clone()).collect();
                state.result.insert("post_acceleration_motion_sequences".into(), Value::Array(post.clone()));
                if state.result["state"] == json!("proved") && post.is_empty() {
                    blocked(&mut state.result, "post_delivery_motion_not_observed");
                }
            }
        }
    } else if state.acceleration_at.is_some() {
        blocked(&mut state.result, "control_input_not_delivered");
    }
    if cancel_seen {
        blocked(&mut state.result, "cancel_requested");
        state.result.insert("cancel_requested".into(), json!(true));
    }
    let start = state.result["brake_start_observation"].clone();
    if start.is_object() && start["fresh"] == json!(true) && !start["distance"].is_null() && !state.result["final_stop_distance"].is_null() {
        let braking = start["distance"].as_f64().unwrap() - state.result["final_stop_distance"].as_f64().unwrap();
        let any_float = start["distance"].is_f64() || state.result["final_stop_distance"].is_f64();
        state.result.insert("observed_braking_distance".into(), if any_float { float(braking) } else { json!(braking as i64) });
    }
    let rows = |rows: &[Map<String, Value>]| Value::Array(rows.iter().cloned().map(Value::Object).collect());
    state.result.insert("baseline".into(), rows(&baseline));
    state.result.insert("motion".into(), rows(&motion));
    state.result.insert("stop_observation_sequences".into(), json!(stop_images));
    state.result.insert("braking_observations".into(), rows(&braking_observations));
    state.result.insert("reduced_speed_sequences".into(), json!(reduced_speed_sequences));
    if state.result["state"] == json!("proved") {
        let requests: Vec<u64> = state.acceleration_records.iter().chain(state.transition_records.iter())
            .chain(state.wheel_records.iter()).chain(state.brake_records.iter()).map(|r| r.sequence).collect();
        diagnostic.update_execution(Update { phase: Some("cleanup".into()),
            processing: Some("finalizing checked motion and stop evidence".into()),
            confirmed_effect: Some(json!({"effect": "post_delivery_motion_and_stop_verified",
                "observation_sequences": stop_images[stop_images.len().saturating_sub(2)..],
                "motion_observation_sequences": state.result["post_acceleration_motion_sequences"], "request_sequences": requests})),
            ..Update::default() });
    }
    let mut result = state.result.clone();
    drop(state);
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
    write_json(&diagnostic.directory.join("approach-probe.json"), &Value::Object(out.clone())).map_err(Exception::runtime)?;
    Ok(out)
}
