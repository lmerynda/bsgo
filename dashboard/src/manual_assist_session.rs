//! Explicit native Manual observer session with opt-in guarded action routines
//! (`manual_assist_session.py`).
//!
//! Starting the session only observes; routines act when started. No mission planner or
//! Autopilot is attached.
//!
//! Deviations, forced by static types:
//! - Session samples are native frames (`Arc<NativeFrame>`): the live view only ever showed
//!   native captures, and the session feeds it every sample.
//! - `runner` is a factory handed the session's observation reader (Python assigned
//!   `runner.snapshot_provider` after construction when it was None).
//! - `on_ready(controller, feed, server_port)` gets the observation feed Python hung on the
//!   controller (`controller.observation_feed`) and the server's port instead of the server.
//! - A marker reader answers `Marker::Classified` or `Marker::Unclassified(state, reason)` (Python:
//!   a `MarkerClassification` or a `(state, reason)` tuple).
//! - A panicking recognizer step reads `mining_selection_recognition_failed: RuntimeError`.

use crate::diagnostics::{DiagnosticRun, Settings, recognition_failures};
use crate::event_log;
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::game_observation::GameObservationFeed;
use crate::live_frame::{LiveFrameDiagnostics, LiveFrameSource, LiveImageError, SampleSource, SourceError};
use crate::manual_assist::{FocusHandover, ManualAssistController, Options, Runner, SnapshotProvider, TrackProvider};
use crate::native_capture::{NativeFrame, WindowGeometry};
use crate::observer_ui::{ActionAdapter, DashboardServer, ImageFailure, ObservationAdapter, Py};
use crate::pyjson;
use crate::recognition::{RecognitionResult, RecognitionWorker, Recognizer, Sample, Source};
use crate::selected_scan_vision::MarkerClassification;
use crate::ship::DispatcherFactory;
use crate::state::{FieldValue, ObservationContext, Snapshot};
use crate::sync::Event;
use crate::tracking::{SelectionTrack, SelectionTracker};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the session and its routines recognize.
pub type SessionSample = Arc<NativeFrame>;
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A paced sample source as the recognition worker reads it (`"Type: message"` errors, as
/// Python's worker reports `f"{stage}_failure: {type(exc).__name__}: {exc}"`).
pub struct SessionSource(pub Box<dyn SampleSource>);

impl Source for SessionSource {
    type Item = SessionSample;

    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<SessionSample>, String> {
        self.0.next_sample(stop_event).map_err(|e| format!("{}: {}", e.type_name, e.message))
    }

    fn close(&mut self) -> Result<(), String> {
        self.0.close();
        Ok(())
    }
}

impl SampleSource for SessionSource {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<SessionSample>, SourceError> {
        self.0.next_sample(stop_event)
    }

    fn close(&mut self) {
        self.0.close();
    }
}

// ---------------------------------------------------------------- SelectionEvidenceRecognizer

/// A marker reader's answer.
pub enum Marker {
    Classified(MarkerClassification),
    /// (scan state, reason): no resource colour was read.
    Unclassified(String, String),
}

pub type MarkerReader = Arc<dyn Fn(&SessionSample, &RecognitionResult) -> Marker + Send + Sync>;

type TrackRow = (ObservationContext, f64, u64, Option<SelectionTrack>);

/// Publish local continuous selection evidence, never a world identity.
pub struct SelectionEvidenceRecognizer {
    recognizer: Mutex<Recognizer<SessionSample>>,
    marker_reader: Option<MarkerReader>,
    tracker: Mutex<SelectionTracker>,
    tracks: Mutex<VecDeque<TrackRow>>,
}

fn field(value: Value, at: f64, valid: bool, reason: Option<&str>) -> FieldValue {
    FieldValue { value, observed_at: at, valid, reason: reason.map(str::to_string) }
}

impl SelectionEvidenceRecognizer {
    pub fn new(recognizer: Recognizer<SessionSample>, marker_reader: Option<MarkerReader>) -> Arc<Self> {
        Arc::new(SelectionEvidenceRecognizer {
            recognizer: Mutex::new(recognizer), marker_reader, tracker: Mutex::new(SelectionTracker::default()),
            tracks: Mutex::new(VecDeque::with_capacity(8)),
        })
    }

    pub fn track_for(&self, snapshot: Option<&Snapshot>) -> Option<SelectionTrack> {
        let snapshot = snapshot?;
        let context = snapshot.context();
        lock(&self.tracks).iter()
            .find(|(c, at, sequence, _)| *c == context && *at == snapshot.acquired_at && *sequence == snapshot.acquisition_sequence)
            .and_then(|row| row.3.clone())
    }

    /// `track_for` as the controller's selection track provider.
    pub fn track_provider(self: &Arc<Self>) -> TrackProvider {
        let this = Arc::clone(self);
        Arc::new(move |snapshot: &Snapshot| Ok(this.track_for(Some(snapshot))))
    }

    /// This recognizer as the worker's (it stays shared with `track_for`).
    pub fn recognizer(self: &Arc<Self>) -> Recognizer<SessionSample> {
        let this = Arc::clone(self);
        Box::new(move |sample: &SessionSample| this.recognize(sample))
    }

    pub fn recognize(&self, sample: &SessionSample) -> Result<RecognitionResult, String> {
        let result = (lock(&self.recognizer))(sample)?;
        if let Some(features) = result.fields.get("features")
            && features.valid && features.value.get("mining").and_then(|m| m.get("enabled")) == Some(&json!(false)) {
            return Ok(result);
        }
        let attempt = catch_unwind(AssertUnwindSafe(|| self.selection_evidence(sample, &result)))
            .unwrap_or_else(|_| Err(Exception::runtime("panic")));
        match attempt {
            Ok(evidence) => Ok(evidence),
            Err(exc) => {
                let reason = format!("mining_selection_recognition_failed: {}", exc.kind);
                let mut fields = result.fields.clone();
                for name in ["selection_track_id", "selected_marker_scan_state", "selected_scan_resource"] {
                    fields.insert(name.into(), field(Value::Null, sample.acquired_at, false, Some(&reason)));
                }
                Ok(RecognitionResult { frame_size: result.frame_size, fields, healthy: result.healthy,
                                       reason: result.reason.clone().or(Some(reason)) })
            }
        }
    }

    fn selection_evidence(&self, sample: &SessionSample, result: &RecognitionResult) -> Result<RecognitionResult, Exception> {
        let at = sample.acquired_at;
        let mut snapshot = Snapshot::new(sample.acquisition_sequence, sample.session_epoch, sample.acquisition_sequence,
            at, crate::clock::monotonic(), &sample.layout, result.frame_size, result.fields.clone());
        snapshot.healthy = result.healthy;
        snapshot.reason = result.reason.clone();
        snapshot.window_id = Sample::window_id(sample);
        let mut snapshot = snapshot.validate().map_err(|e| Exception::value(e.0))?;
        if let Some(scanner) = crate::stationary_scan::scanner_target_values(Some(&snapshot), crate::clock::monotonic()) {
            for name in ["target_identity", "target_max_hp"] {
                if let Some(value) = scanner.get(name)
                    && !snapshot.fields.get(name).is_some_and(|f| f.valid) {
                    snapshot.fields.insert(name.into(), FieldValue::new(value.clone(), at).map_err(|e| Exception::value(e.0))?);
                }
            }
        }
        let track = lock(&self.tracker).update(&snapshot, crate::clock::monotonic(), &[]);
        {
            let mut tracks = lock(&self.tracks);
            if tracks.len() == 8 {
                tracks.pop_front();
            }
            tracks.push_back((snapshot.context(), snapshot.acquired_at, snapshot.acquisition_sequence, track.clone()));
        }
        let confirmed = track.as_ref().is_some_and(|t| t.continuity == "confirmed" && t.last_evidence_at == at);
        let mut fields: IndexMap<String, FieldValue> = result.fields.clone();
        fields.insert("selection_track_id".into(), field(
            if confirmed { json!(track.as_ref().unwrap().track_id) } else { Value::Null }, at, confirmed,
            if confirmed { None } else { Some("local_selection_continuity_unverified") }));
        if let Some(reader) = &self.marker_reader {
            let (state, reason, resource, resource_reason) = match reader(sample, result) {
                Marker::Classified(marker) => (marker.scan_state.to_string(), marker.reason.to_string(),
                                               marker.resource.map(str::to_string), marker.resource_reason.to_string()),
                Marker::Unclassified(state, reason) => (state, reason, None, "resource_color_unverified".to_string()),
            };
            let scanned = state == "scanned";
            fields.insert("selected_marker_scan_state".into(), field(
                if scanned { json!(state) } else { Value::Null }, at, scanned, Some(&reason)));
            let valid_resource = scanned && resource.as_deref().is_some_and(|r| ["Water", "Titanium", "Tylium", "empty"].contains(&r));
            fields.insert("selected_scan_resource".into(), field(
                if valid_resource { json!(resource) } else { Value::Null }, at, valid_resource, Some(&resource_reason)));
        }
        Ok(RecognitionResult { frame_size: result.frame_size, fields, healthy: result.healthy, reason: result.reason.clone() })
    }
}

// ---------------------------------------------------------------- RecoveringSource

pub type SourceFactory = Arc<dyn Fn() -> Result<Box<dyn SampleSource>, SourceError> + Send + Sync>;

/// The passive game feed, rebuilt after a failed capture instead of ending the session.
///
/// Live 2026-11-24 02:49: the window capture saw no fresh game frame for 4 s, the session
/// ended on that one failure, its closing stopped a running farm, and every control then read
/// controller_closed until the dashboard was restarted. A failure now closes the capture and
/// builds a new one every `retry` s; only `grace` s of nothing but failures end the session
/// (a closed or resized window still does). Meanwhile the feed simply has no fresh image, so
/// routines wait as for any stale observation.
pub struct RecoveringSource {
    factory: SourceFactory,
    pub grace: f64,
    pub retry: f64,
    clock: Clock,
    source: Option<Box<dyn SampleSource>>,
}

impl RecoveringSource {
    pub fn new(factory: SourceFactory, grace: f64, retry: f64, clock: Option<Clock>) -> Result<Self, SourceError> {
        let source = factory()?;
        Ok(RecoveringSource { factory, grace, retry, clock: clock.unwrap_or_else(|| Arc::new(crate::clock::monotonic)),
                              source: Some(source) })
    }
}

impl SampleSource for RecoveringSource {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<SessionSample>, SourceError> {
        let mut failed_at: Option<f64> = None;
        loop {
            let attempt = match self.source.as_mut() {
                Some(source) => source.next_sample(stop_event),
                None => match (self.factory)() {
                    Ok(source) => self.source.insert(source).next_sample(stop_event),
                    Err(error) => Err(error),
                },
            };
            match attempt {
                Ok(sample) => {
                    if let Some(failed) = failed_at {
                        event_log::emit("session", "capture_recovered", None,
                            json!({"seconds": pyjson::float(pyjson::round_to((self.clock)() - failed, 1))}));
                    }
                    return Ok(sample);
                }
                Err(error) => {
                    let now = (self.clock)();
                    let described = format!("{}: {}", error.type_name, error.message);
                    let failed = *failed_at.get_or_insert_with(|| {
                        event_log::emit("session", "capture_stalled", None,
                            json!({"error": described, "grace_seconds": pyjson::float(self.grace)}));
                        now
                    });
                    self.close();
                    if now - failed >= self.grace {
                        event_log::emit("session", "capture_given_up", None,
                            json!({"error": described, "seconds": pyjson::float(pyjson::round_to(now - failed, 1))}));
                        return Err(error);
                    }
                    if stop_event.wait(Some(self.retry)) {
                        return Ok(None);
                    }
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(mut source) = self.source.take() {
            let _ = catch_unwind(AssertUnwindSafe(|| source.close()));
        }
    }
}

// ---------------------------------------------------------------- ExactWindowHandover

pub type Inspect = Arc<dyn Fn(isize, u32) -> Result<WindowGeometry, String> + Send + Sync>;

/// Opt-in focus requests are exact-window actions with before/after guards.
pub struct ExactWindowHandover {
    pub geometry: WindowGeometry,
    inspect: Inspect,
    foreground: Arc<dyn Fn() -> isize + Send + Sync>,
    focus: Arc<dyn Fn(isize) -> bool + Send + Sync>,
    unoccluded: Arc<dyn Fn(&WindowGeometry) -> Result<(), String> + Send + Sync>,
}

impl ExactWindowHandover {
    pub fn new(geometry: WindowGeometry, inspect: Inspect, foreground: Arc<dyn Fn() -> isize + Send + Sync>,
               focus: Arc<dyn Fn(isize) -> bool + Send + Sync>,
               unoccluded: Option<Arc<dyn Fn(&WindowGeometry) -> Result<(), String> + Send + Sync>>) -> Self {
        ExactWindowHandover { geometry, inspect, foreground, focus, unoccluded: unoccluded.unwrap_or_else(|| Arc::new(|_| Ok(()))) }
    }

    pub fn ready(&self) -> Option<String> {
        let checked = (|| -> Result<Option<String>, String> {
            let actual = (self.inspect)(self.geometry.hwnd, self.geometry.pid)?;
            if actual != self.geometry {
                return Ok(Some("exact_game_window_geometry_or_title_changed".into()));
            }
            (self.unoccluded)(&actual)?;
            if (self.foreground)() != self.geometry.hwnd {
                return Ok(Some("waiting_for_game_focus".into()));
            }
            Ok(None)
        })();
        checked.unwrap_or_else(|error| Some(format!("game_window_guard_failed: {error}")))
    }

    pub fn call(&self, cause: &str) -> Value {
        let attempt = (|| -> Result<Option<String>, String> {
            let actual = (self.inspect)(self.geometry.hwnd, self.geometry.pid)?;
            if actual != self.geometry {
                return Err("exact_game_window_geometry_or_title_changed".into());
            }
            // Raising the game is how an overlapping window stops covering it;
            // ready() still requires an unoccluded client before any input.
            if (self.foreground)() != self.geometry.hwnd && !(self.focus)(self.geometry.hwnd) {
                return Err("exact_game_window_focus_request_failed".into());
            }
            Ok(self.ready())
        })();
        let (accepted, reason) = match attempt {
            Ok(reason) => (reason.is_none(), reason),
            Err(error) => (false, Some(error)),
        };
        json!({"accepted": accepted, "reason": reason, "cause": cause, "hwnd": self.geometry.hwnd, "pid": self.geometry.pid})
    }
}

// ---------------------------------------------------------------- the session

/// The session's routines, built once it has an observation reader.
pub type RunnerFactory = Box<dyn FnOnce(SnapshotProvider) -> Arc<dyn Runner> + Send>;
pub type RecognizerFactory = Box<dyn FnOnce() -> Result<Recognizer<SessionSample>, Exception> + Send>;
pub type ServerFactory = Box<dyn FnOnce(Arc<dyn ActionAdapter>) -> std::io::Result<DashboardServer> + Send>;
pub type OnReady = Arc<dyn Fn(Arc<ManualAssistController>, Option<Arc<GameObservationFeed>>, Option<u16>) + Send + Sync>;

/// `run_manual_assist_session`'s keyword arguments, with Python's defaults.
pub struct SessionArgs {
    pub source_factory: SourceFactory,
    pub recognizer_factory: RecognizerFactory,
    pub runner: Option<RunnerFactory>,
    pub configuration: Value,
    pub cancel_file: Option<PathBuf>,
    pub activation_ready: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    pub focus_handover: Option<FocusHandover>,
    pub wheel_point: Option<Value>,
    pub selection_track_provider: Option<TrackProvider>,
    pub action_output_root: Option<PathBuf>,
    pub focus_handover_capability: Option<FocusHandover>,
    pub wheel_point_description: Value,
    pub server_factory: Option<ServerFactory>,
    pub on_ready: Option<OnReady>,
    pub synthetic: bool,
    pub shutdown_timeout: f64,
    pub capture_grace: f64,
}

impl SessionArgs {
    pub fn new(source_factory: SourceFactory, recognizer_factory: RecognizerFactory, configuration: Value) -> Self {
        SessionArgs { source_factory, recognizer_factory, runner: None, configuration, cancel_file: None,
            activation_ready: None, focus_handover: None, wheel_point: None, selection_track_provider: None,
            action_output_root: None, focus_handover_capability: None, wheel_point_description: Value::Null,
            server_factory: None, on_ready: None, synthetic: false, shutdown_timeout: 40., capture_grace: 60. }
    }
}

/// The controller as the session's own observer server sees it, with the live view Python hung
/// on the controller (`controller.live_frame_snapshot`, `controller.live_frame_image`).
pub struct SessionActions {
    pub controller: Arc<ManualAssistController>,
    pub feed: Arc<GameObservationFeed>,
}

impl ObservationAdapter for SessionActions {}

impl ActionAdapter for SessionActions {
    fn actions_snapshot(&self) -> Py<Value> {
        ActionAdapter::actions_snapshot(&self.controller)
    }
    fn start_action(&self, name: &str, request: Value) -> Py<Value> {
        ActionAdapter::start_action(&self.controller, name, request)
    }
    fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value> {
        ActionAdapter::stop_action(&self.controller, name, source)
    }
    fn has_stop_everything(&self) -> bool {
        true
    }
    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        ActionAdapter::stop_everything(&self.controller, source)
    }
    fn focus_handover_snapshot(&self) -> Option<Py<Value>> {
        ActionAdapter::focus_handover_snapshot(&self.controller)
    }
    fn set_focus_handover(&self, enabled: &Value) -> Option<Py<Value>> {
        ActionAdapter::set_focus_handover(&self.controller, enabled)
    }
    fn live_frame_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(self.feed.frames.snapshot()))
    }
    fn live_frame_image(&self, identity: &str, version: u64) -> Option<Result<(Vec<u8>, String), ImageFailure>> {
        Some(live_image(&self.feed, identity, version))
    }
    fn close_map(&self) -> Option<Py<Value>> {
        ActionAdapter::close_map(&self.controller)
    }
    fn stop_movement(&self) -> Option<Py<Value>> {
        ActionAdapter::stop_movement(&self.controller)
    }
}

/// The feed's JPEG of one frame version, as the observer serves it.
pub fn live_image(feed: &GameObservationFeed, identity: &str, version: u64) -> Result<(Vec<u8>, String), ImageFailure> {
    feed.frames.image(identity, version).map(|(bytes, kind)| (bytes.to_vec(), kind.to_string()))
        .map_err(|e: LiveImageError| ImageFailure::Live(e))
}

fn update(phase: &str, processing: &str, waiting_for: &str, expected: &str) -> Update {
    Update { phase: Some(phase.into()), processing: Some(processing.into()), waiting_for: Some(waiting_for.into()),
             expected_next_step: Some(expected.into()), ..Update::default() }
}

/// Observation has no time cap. Controls start only from explicit actions. Returns the
/// diagnostic report (`DiagnosticRun.close`).
pub fn run_manual_assist_session(output: &Path, args: SessionArgs) -> Result<Value, Exception> {
    if !(args.shutdown_timeout > 0. && args.shutdown_timeout <= 45.) {
        return Err(Exception::value("shutdown_timeout"));
    }
    let cancel = args.cancel_file.as_deref().map(crate::observer_ui::resolve);
    let feed = Arc::new(GameObservationFeed::default());
    let mut configuration = match &args.configuration {
        Value::Object(map) => map.clone(),
        _ => return Err(Exception::new("TypeError", "configuration must be a mapping")),
    };
    for (key, value) in [("synthetic", json!(args.synthetic)), ("capture_interval_real_seconds", pyjson::float(0.5)),
                         ("maximum_image_age", pyjson::float(2.)), ("total_time_limit", Value::Null),
                         ("mission_decisions_owner", json!("human")), ("autopilot_attached", json!(false)),
                         ("routine_frames", json!(64)),
                         ("routine_frame_retention", json!("first64; later routine images budget-skipped")),
                         ("cancel_file", json!(cancel.as_ref().map(|c| c.display().to_string())))] {
        configuration.insert(key.into(), value);
    }
    let mode = if args.synthetic { "synthetic_manual_assist_passive_observer" } else { "native_manual_assist_passive_observer" };
    let diagnostic = DiagnosticRun::new(output, mode, &Value::Object(configuration),
                                        Settings { max_frames: Some(64), ..Settings::default() })
        .map_err(Exception::runtime)?;
    let provider: SnapshotProvider = {
        let feed = Arc::clone(&feed);
        Arc::new(move || Ok(feed.latest()))
    };
    // Routines that judge their own effects (Auto-fight) read the same feed.
    let runner = args.runner.map(|factory| factory(Arc::clone(&provider)));
    let mut options = Options::new(provider);
    options.runner = runner;
    options.activation_ready = args.activation_ready;
    options.focus_handover_capability = args.focus_handover_capability;
    options.wheel_point_description = args.wheel_point_description;
    options.focus_handover = args.focus_handover;
    options.wheel_point = args.wheel_point;
    options.selection_track_provider = args.selection_track_provider;
    options.action_output_root = args.action_output_root;
    let controller = ManualAssistController::new(output.join("actions"), options)?;
    let live_frames = Arc::clone(&feed.frames);

    let mut source: Option<Arc<Mutex<SessionSource>>> = None;
    let mut worker: Option<Arc<Mutex<RecognitionWorker<Arc<Mutex<SessionSource>>>>>> = None;
    let mut server: Option<(crate::http::Shutdown, std::thread::JoinHandle<()>)> = None;
    let mut error: Option<String> = None;
    let mut shutdown = Map::new();
    let mut result = json!({"state": "recorded", "reason": "not_started", "mining_ready": false,
                            "actual_mode": "manual", "mission_decisions_owner": "human"});
    let set = |result: &mut Value, state: &str, reason: &str| {
        result["state"] = json!(state);
        result["reason"] = json!(reason);
    };
    let body = catch_unwind(AssertUnwindSafe(|| -> Result<(), Exception> {
        if cancel.as_ref().is_some_and(|c| c.exists()) {
            set(&mut result, "canceled", "session_cancel_requested");
            return Ok(());
        }
        let recovering = RecoveringSource::new(args.source_factory, args.capture_grace, 1., None)
            .map_err(|e| Exception::new(&e.type_name, e.message))?;
        let opened = Arc::new(Mutex::new(SessionSource(Box::new(LiveFrameSource { source: recovering, frames: Arc::clone(&live_frames) }))));
        source = Some(Arc::clone(&opened));
        let recognizer = (args.recognizer_factory)()?;
        let observations = Arc::new(LiveFrameDiagnostics { diagnostic: Arc::clone(&diagnostic), frames: Arc::clone(&live_frames) });
        let running = Arc::new(Mutex::new(RecognitionWorker::new(opened, recognizer, Arc::clone(&feed.store), None,
                                                                Some(observations))));
        worker = Some(Arc::clone(&running));
        diagnostic.attach(Some(running.clone()), Some(Arc::clone(&feed.store)), None, None, None).map_err(Exception::runtime)?;
        diagnostic.update_execution(update("observing", "reading HUD; Manual mission ownership",
            "an image or an explicit Manual action request", "publish readings; input requires a separately accepted action"));
        lock(&running).start().map_err(Exception::runtime)?;
        let mut port = None;
        if let Some(factory) = args.server_factory {
            let adapter: Arc<dyn ActionAdapter> = Arc::new(SessionActions { controller: Arc::clone(&controller), feed: Arc::clone(&feed) });
            let bound = factory(adapter).map_err(|e| Exception::new("OSError", e.to_string()))?;
            port = Some(bound.server_port());
            let handle = bound.shutdown_handle();
            let thread = std::thread::Builder::new().name("manual-assist-observer-http".into())
                .spawn(move || bound.serve_forever()).map_err(|e| Exception::runtime(e.to_string()))?;
            server = Some((handle, thread));
        }
        if let Some(on_ready) = &args.on_ready {
            on_ready(Arc::clone(&controller), Some(Arc::clone(&feed)), port);
        }
        let configured = |name: &str| args.configuration.get(name).cloned().unwrap_or(Value::Null);
        event_log::emit("session", "session_started", None, json!({"output": output.display().to_string(),
            "window": configured("hwnd"), "pid": configured("expected_pid"), "client_size": configured("client_size")}));
        let mut sequence = 0;
        loop {
            if let Some(cancel) = cancel.as_ref().filter(|c| c.exists()) {
                set(&mut result, "canceled", "session_cancel_requested");
                let why = std::fs::read(cancel).ok().map(|b| String::from_utf8_lossy(&b).trim().to_string());
                event_log::emit("session", "session_cancel_requested", None, json!({"requested_by": why}));
                break;
            }
            let snapshot = feed.store.wait_for_sequence(sequence, 0.1).map_err(|e| Exception::value(e.0))?;
            let state = ManualAssistController::actions_snapshot(&controller);
            diagnostic.set_control_status(&json!({"actual_mode": "manual", "requested_mode": "manual", "pending": false,
                "app_control_enabled": state["app_control_enabled"], "decisions_enabled": false,
                "mission_decisions_owner": "human", "routine_decisions_enabled": state["routine_decisions_enabled"],
                "routine_ownership": state["ownership"], "attached_controller": "manual_assist",
                "autopilot_available": false, "reason": "manual_assist_only"}));
            if let Some(snapshot) = snapshot {
                sequence = snapshot.sequence;
                let reasons = recognition_failures(&snapshot);
                let joined = reasons.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ");
                let why = snapshot.reason.clone().filter(|r| !r.is_empty()).or((!joined.is_empty()).then_some(joined));
                let mut step = update("observing", "reading HUD; mission decisions belong to the human",
                    "the next image or an explicitly assessed Manual action", "publish readings and actual temporary routine ownership");
                step.reason = why.clone();
                step.blocker = why;
                step.progress = Some(format!("current observation {}", snapshot.sequence));
                diagnostic.update_execution(step);
            }
            let (end_reason, worker_error, processed) = {
                let running = lock(&running);
                (running.end_reason(), running.error(), running.processed())
            };
            if let Some(end_reason) = end_reason {
                error = worker_error.clone();
                set(&mut result, if worker_error.is_some() { "blocked" } else { "recorded" },
                    worker_error.as_deref().unwrap_or(&end_reason));
                event_log::emit("session", "observation_ended", None,
                    json!({"end_reason": end_reason, "error": worker_error, "frames": processed}));
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    })).unwrap_or_else(|panic| Err(Exception::runtime(panic_message(panic))));
    if let Err(exc) = body {
        error = Some(exc.described());
        set(&mut result, "blocked", &exc.described());
        event_log::error("session", "session_error", &exc, None, Value::Null);
    }
    let reason_text = result["reason"].as_str().unwrap_or_default().to_string();
    live_frames.disconnect(error.as_deref().unwrap_or(&reason_text));
    // Keep recognition available while the canceled action verifies its
    // actual stop. Shutdown never automatically takes game focus.
    let closed = controller.close(args.shutdown_timeout, Some(&format!("session ended: {reason_text}")));
    shutdown.insert("manual_actions".into(), json!(closed));
    feed.set_connected(false);
    result["manual_actions"] = ManualAssistController::actions_snapshot(&controller);
    if !closed {
        let unresolved = error.clone().unwrap_or_else(|| "manual_action_ownership_unresolved; human intervention required".into());
        error = Some(unresolved.clone());
        set(&mut result, "blocked", &unresolved);
    }
    let mut server_stopped = true;
    if let Some((handle, thread)) = server {
        handle.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        server_stopped = thread.is_finished();
    }
    shutdown.insert("observer_server".into(), json!(server_stopped));
    let recognition = match &worker {
        Some(worker) => {
            let mut worker = lock(worker);
            worker.stop();
            worker.join(2.).unwrap_or(false)
        }
        None => true,
    };
    shutdown.insert("recognition".into(), json!(recognition));
    shutdown.insert("source".into(), json!(recognition));
    if let Some(source) = &source
        && recognition && catch_unwind(AssertUnwindSafe(|| lock(source).0.close())).is_err() {
        shutdown.insert("source".into(), json!(false));
        error = error.or(Some("source close failed".into()));
    }
    event_log::emit("session", "session_ended", None, json!({"state": result["state"], "reason": result["reason"],
        "error": error, "shutdown": shutdown}));
    let mut status = match controller.snapshot() {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    status.insert("mission_decisions_owner".into(), json!("human"));
    status.insert("routine_ownership".into(), ManualAssistController::actions_snapshot(&controller)["ownership"].clone());
    diagnostic.set_control_status(&Value::Object(status));
    diagnostic.close(&shutdown, &result, error.as_deref(), 2.).map_err(Exception::runtime)
}

// ---------------------------------------------------------------- native binding

/// `source(interval, action)`: a capture source of the pinned window (action captures need
/// the foreground; observation captures use Windows Graphics Capture).
pub type CaptureFactory = Arc<dyn Fn(f64, bool) -> Result<SessionSource, Exception> + Send + Sync>;
/// A HUD reader for the pinned window; `Some(provider)` says whether mining is switched on.
pub type ReaderFactory = Arc<dyn Fn(Option<Box<dyn Fn() -> bool + Send>>) -> Result<Recognizer<SessionSample>, Exception> + Send + Sync>;

/// Python's `native_binding` tuple: (geometry, source, recognizer, dispatcher, ready, handover).
#[derive(Clone)]
pub struct Binding {
    pub geometry: WindowGeometry,
    pub source: CaptureFactory,
    pub recognizer: ReaderFactory,
    pub dispatcher: DispatcherFactory,
    pub ready: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    pub handover: Option<FocusHandover>,
}

/// Create explicit guarded factories. Calling this requires a real window.
#[cfg(windows)]
pub fn native_binding(hwnd: isize, pid: u32, profile: &str, allow_focus_handover: bool) -> Result<Binding, Exception> {
    use crate::native_capture::{NativeCapture, NativeSource, Win32, inspect_window};
    use crate::native_input::{DispatcherOptions, NativeInputDispatcher};
    use crate::startup_layout::{StartupHudRecognizer, StartupLayout};
    let capture_error = |e: crate::native_capture::NativeCaptureError| Exception::new("NativeCaptureError", e.0);
    let geometry = inspect_window(hwnd, Some(pid)).map_err(capture_error)?;
    if geometry.title != "Battlestar Galactica Online" {
        return Err(Exception::value("unexpected_game_window_title"));
    }
    if profile != "largehud-20261003" {
        return Err(Exception::value("manual_assist_requires_explicit_large_hud_profile"));
    }
    let client_size = (geometry.client_size.0 as u32, geometry.client_size.1 as u32);
    let layout = StartupLayout::new(client_size).map_err(Exception::value)?;
    let control_reason = layout.control_reason().unwrap_or_default().to_string();
    let focus: Arc<dyn Fn(isize) -> bool + Send + Sync> = Arc::new(|window: isize| {
        // SAFETY: a plain user32 request naming the pinned top-level window.
        unsafe { windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(crate::native_capture::hwnd_handle(window)).as_bool() }
    });
    let unoccluded: Arc<dyn Fn(&WindowGeometry) -> Result<(), String> + Send + Sync> = Arc::new(|actual: &WindowGeometry| {
        // Geometry is in physical pixels; hit-testing must use the same space.
        let api = Win32;
        api.dpi_context(|| match api.ensure_unoccluded(actual) {
            Ok(()) => Ok(()),
            Err(covered) => {
                // A remote-desktop panel over the game is minimized, then the guard decides again.
                let cleared = api.minimize_covering(actual, &["rustdesk.exe"]);
                if cleared.is_empty() {
                    return Err(covered);
                }
                event_log::emit("launcher", "covering_window_minimized", None, json!({"windows": cleared}));
                std::thread::sleep(Duration::from_millis(300));
                api.ensure_unoccluded(actual)
            }
        }).map_err(|e| e.0)
    });
    let inspect: Inspect = Arc::new(|h, p| inspect_window(h, Some(p)).map_err(|e| e.0));
    let handover = Arc::new(ExactWindowHandover::new(geometry.clone(), inspect, Arc::new(|| Win32.foreground_hwnd()), focus,
                                                     Some(unoccluded)));
    let source: CaptureFactory = {
        let (geometry, profile, input_supported, reason) = (geometry.clone(), profile.to_string(), layout.input_supported(), control_reason.clone());
        Arc::new(move |interval: f64, action: bool| {
            // Action captures serve the scaled-HUD routines too; the launcher refuses the rest.
            if action && !input_supported {
                return Err(Exception::value(reason.clone()));
            }
            if inspect_window(hwnd, Some(pid)).map_err(capture_error)? != geometry {
                return Err(Exception::value("pinned_game_window_changed"));
            }
            let capture = NativeCapture::new(hwnd, pid, action, &profile, !action).map_err(capture_error)?;
            if capture.geometry != geometry {
                capture.close();
                return Err(Exception::value("pinned_game_window_changed"));
            }
            let native = NativeSource::new(capture, interval).map_err(|e| Exception::value(e.0))?;
            Ok(SessionSource(Box::new(native)))
        })
    };
    let dispatcher: DispatcherFactory = {
        let (geometry, input_supported, reason) = (geometry.clone(), layout.input_supported(), control_reason.clone());
        Arc::new(move |backend, journal| {
            // Other sizes allow only the scaled-HUD routines; the launcher refuses the rest.
            if !input_supported {
                return Err(Exception::value(reason.clone()));
            }
            let options = DispatcherOptions { journal, keyboard_mode: "virtual_key".into(), minimum_key_hold_seconds: 0.05,
                minimum_mouse_hold_seconds: 0.05, minimum_mouse_settle_seconds: 0.05, ..DispatcherOptions::default() };
            let native = NativeInputDispatcher::new(backend, hwnd, pid, geometry.client_size, geometry.screen_origin, options)
                .map_err(|e| Exception::value(e.0))?;
            Ok(Arc::new(Arc::new(native)) as Arc<dyn crate::ship::Dispatcher>)
        })
    };
    // One startup calibration per window; every recognizer built for it shares the HUD scale.
    let calibration = Arc::new(crate::hud_scale::HudScaleTracker::default());
    let recognizer: ReaderFactory = {
        let profile = profile.to_string();
        Arc::new(move |mining: Option<Box<dyn Fn() -> bool + Send>>| {
            let mut reader = StartupHudRecognizer::new(client_size, &profile, mining.unwrap_or_else(|| Box::new(|| true)),
                                                       Some(Arc::clone(&calibration))).map_err(Exception::value)?;
            Ok(Box::new(move |sample: &SessionSample| reader.recognize(sample)) as Recognizer<SessionSample>)
        })
    };
    let ready: Arc<dyn Fn() -> Option<String> + Send + Sync> = if layout.input_supported() {
        let handover = Arc::clone(&handover);
        Arc::new(move || handover.ready())
    } else {
        Arc::new(move || Some(control_reason.clone()))
    };
    let handover: Option<FocusHandover> = (allow_focus_handover && layout.control_supported()).then(|| {
        Arc::new(move |cause: &str| Ok(handover.call(cause))) as FocusHandover
    });
    Ok(Binding { geometry, source, recognizer, dispatcher, ready, handover })
}

// ---------------------------------------------------------------- the CLI

const USAGE: &str = "usage: bsgo-dashboard manual-assist-session --hwnd HWND --pid PID --profile {largehud-20261003} \
--output OUTPUT [--runs-root RUNS_ROOT] --cancel-file CANCEL_FILE [--port PORT] --wheel-x WHEEL_X --wheel-y WHEEL_Y \
[--flight-point-assessed] [--allow-action-focus-handover]";

/// `python -m bsgo_offline.manual_assist_session ...`: one pinned session with its own observer
/// server; prints the report summary; the exit code.
#[cfg(windows)]
pub fn main(argv: &[String]) -> i32 {
    let fail = |message: &str| {
        eprintln!("{USAGE}\nmanual_assist_session: error: {message}");
        2
    };
    let mut values: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let (mut assessed, mut handover_allowed) = (false, false);
    let mut args = argv.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--flight-point-assessed" => assessed = true,
            "--allow-action-focus-handover" => handover_allowed = true,
            "--hwnd" | "--pid" | "--profile" | "--output" | "--runs-root" | "--cancel-file" | "--port" | "--wheel-x" | "--wheel-y" => {
                let Some(value) = args.next() else { return fail(&format!("argument {arg}: expected one argument")) };
                values.insert(&arg[2..], value.clone());
            }
            other => return fail(&format!("unrecognized arguments: {other}")),
        }
    }
    for required in ["hwnd", "pid", "profile", "output", "cancel-file", "wheel-x", "wheel-y"] {
        if !values.contains_key(required) {
            return fail(&format!("the following arguments are required: --{required}"));
        }
    }
    let int = |name: &str| values.get(name).map(|v| v.parse::<i64>());
    let (Some(Ok(hwnd)), Some(Ok(pid)), Some(Ok(wheel_x)), Some(Ok(wheel_y))) = (int("hwnd"), int("pid"), int("wheel-x"), int("wheel-y")) else {
        return fail("argument: invalid int value");
    };
    let port = match int("port") {
        None => 8765,
        Some(Ok(port)) => port,
        Some(Err(_)) => return fail("argument --port: invalid int value"),
    };
    if values["profile"] != "largehud-20261003" {
        return fail("argument --profile: invalid choice");
    }
    if hwnd <= 0 || pid <= 0 || !(0..=65535).contains(&port) {
        return fail("positive HWND/PID and port0..65535 required");
    }
    if wheel_x < 0 || wheel_y < 0 {
        return fail("wheel point coordinates must be nonnegative");
    }
    let output = PathBuf::from(&values["output"]);
    let runs_root = PathBuf::from(values.get("runs-root").map_or("logs/mining/live-20261003", String::as_str));
    let binding = match native_binding(hwnd as isize, pid as u32, &values["profile"], handover_allowed) {
        Ok(binding) => binding,
        Err(exc) => {
            eprintln!("{}", exc.described());
            return 1;
        }
    };
    let size = binding.geometry.client_size;
    if wheel_x >= size.0 as i64 || wheel_y >= size.1 as i64 {
        return fail("wheel point must be inside the discovered native game client");
    }
    let marker_reader: MarkerReader = Arc::new(|sample: &SessionSample, result: &RecognitionResult| {
        let selected = result.fields.get("asteroid_selected");
        if !selected.is_some_and(|s| s.valid && s.value == json!(true)) {
            return Marker::Unclassified("unknown".into(), "selected_marker_not_verified".into());
        }
        let scale = crate::visible_scan_probe::hud_scale(result);
        match crate::selected_scan_vision::read_selected_marker(&sample.to_image(), true, scale) {
            (Some(_), Some(classification), _) => Marker::Unclassified(classification.scan_state.into(), classification.reason.into()),
            (_, _, reason) => Marker::Unclassified("unknown".into(), reason.into()),
        }
    });
    let geometry = binding.geometry.clone();
    let profile = values["profile"].clone();
    let mut configuration = json!({"hwnd": hwnd, "expected_pid": pid, "profile": profile,
        "client_size": [size.0, size.1], "screen_origin": [geometry.screen_origin.0, geometry.screen_origin.1],
        "capture_mode": "window_graphics_capture", "foreground_required_for_observation": false,
        "foreground_required_for_input": true, "minimum_key_hold_seconds": 0.05,
        "focus_handover_enabled": handover_allowed, "flight_point_assessed": assessed, "wheel_point": [wheel_x, wheel_y]});
    let layout = crate::startup_layout::StartupLayout::new((size.0 as u32, size.1 as u32)).expect("a live client has a size");
    configuration["startup_layout"] = Value::Object(layout.metadata());
    let wheel_point = json!([wheel_x, wheel_y]);
    let reader = match (binding.recognizer)(None) {
        Ok(reader) => reader,
        Err(exc) => {
            eprintln!("{}", exc.described());
            return 1;
        }
    };
    let continuous = SelectionEvidenceRecognizer::new(reader, Some(marker_reader));
    let runner: RunnerFactory = {
        let (binding, configuration, wheel_point, profile) = (binding.clone(), configuration.clone(), wheel_point.clone(), profile.clone());
        Box::new(move |provider| routines(&binding, &profile, configuration, wheel_point, assessed, Some(provider), "native",
                                         Some(crate::stats::db()), None))
    };
    let mut session = SessionArgs::new({
        let source = Arc::clone(&binding.source);
        Arc::new(move || source(0.5, false).map(|s| Box::new(s) as Box<dyn SampleSource>)
            .map_err(|e| SourceError { type_name: e.kind, message: e.message }))
    }, {
        let continuous = Arc::clone(&continuous);
        Box::new(move || Ok(continuous.recognizer()))
    }, configuration);
    session.selection_track_provider = Some(continuous.track_provider());
    session.runner = Some(runner);
    session.cancel_file = Some(PathBuf::from(&values["cancel-file"]));
    session.activation_ready = Some(Arc::clone(&binding.ready));
    session.focus_handover = binding.handover.clone();
    session.wheel_point = Some(wheel_point);
    session.action_output_root = Some(runs_root.clone());
    session.server_factory = Some(Box::new(move |actions| crate::observer_ui::make_server(&runs_root, port as u16,
        crate::observer_ui::Adapters { action_adapter: Some(actions), ..Default::default() })));
    session.on_ready = Some(Arc::new(|_, _, port| println!("Manual session: http://127.0.0.1:{}/", port.unwrap_or(0))));
    let report = match run_manual_assist_session(&output, session) {
        Ok(report) => report,
        Err(exc) => {
            eprintln!("{}", exc.described());
            return 1;
        }
    };
    let summary = json!({"output": crate::observer_ui::resolve(&output).display().to_string(), "result": report["result"],
                         "shutdown": report["shutdown"], "error": report["error"]});
    println!("{}", pyjson::dumps(&summary, pyjson::Options { indent: Some(2), ..pyjson::DEFAULT }).unwrap_or_default());
    let clean = report["shutdown"].as_object().is_some_and(|s| s.values().all(|v| crate::manual_assist::truthy(Some(v))));
    if crate::manual_assist::truthy(Some(&report["error"])) || !clean { 1 } else { 0 }
}

/// The guarded routines for a bound window (`GuardedManualRoutines(...)`).
#[allow(clippy::too_many_arguments)]
pub fn routines(binding: &Binding, profile: &str, configuration: Value, wheel_point: Value, flight_point_assessed: bool,
                snapshot_provider: Option<SnapshotProvider>, scope: &str, stats_db: Option<PathBuf>,
                stats_directory: Option<PathBuf>) -> Arc<dyn Runner> {
    use crate::manual_routines::{GuardedManualRoutines, RoutinesOptions};
    let geometry = &binding.geometry;
    let mut options: RoutinesOptions<SessionSource> = RoutinesOptions::new(Arc::clone(&binding.dispatcher), profile,
        &format!("{}:{}", geometry.pid, geometry.hwnd), (geometry.client_size.0 as u32, geometry.client_size.1 as u32));
    let source = Arc::clone(&binding.source);
    options.source_factory = Some(Arc::new(move |interval| source(interval, true)));
    let reader = Arc::clone(&binding.recognizer);
    options.recognizer_factory = Some(Arc::new(move || reader(None)));
    options.configuration = configuration;
    options.scope = scope.into();
    options.wheel_point = Some(wheel_point);
    options.flight_point_assessed = flight_point_assessed;
    options.snapshot_provider = snapshot_provider;
    options.stats_db = stats_db;
    options.stats_directory = stats_directory;
    Arc::new(GuardedManualRoutines::new(options).expect("the scope is native or synthetic"))
}

fn panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    panic.downcast_ref::<&str>().map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}
