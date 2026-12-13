//! Independent recognition worker and adapter for the calibrated HUD reader (`recognition.py`).
//!
//! Deviations: samples are any `Sample` (Python duck-typed `geometry`, `window_id`, `to_image`);
//! a source or recognizer fails with an error string or a panic, so failure reasons read
//! `"{stage}_failure: {message}"` without Python's exception class name; `join` waits on a
//! finished flag because std threads have no timed join; `load_hud_reader` has no
//! `reader_path` (the reader is compiled in); saved frames decode with the `image` crate.

use crate::diagnostics::{DiagnosticRun, FrameSource};
use crate::events::{EventDetector, EventEvidence};
use crate::hud_reader::HudReader;
use crate::native_capture::NativeFrame;
use crate::pil::{self, Filter};
use crate::replay::FrameSample;
use crate::ship_telemetry::ShipTelemetryReader;
use crate::state::{FieldValue, Snapshot, SnapshotStore};
use crate::stationary_scan::StationaryScanReader;
use crate::sync::Event;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub const HUD_FIELDS: [&str; 9] = ["distance", "speed", "asteroid_selected", "target_identity",
                                   "target_portrait", "target_max_hp", "target_current_hp",
                                   "hull_current", "hull_max"];

#[derive(Debug, Clone, PartialEq)]
pub struct RecognitionResult {
    pub frame_size: (u32, u32),
    pub fields: IndexMap<String, FieldValue>,
    pub healthy: bool,
    pub reason: Option<String>,
}

/// One captured frame as the worker and recognizers see it.
pub trait Sample: Send + Sync {
    fn layout(&self) -> &str;
    fn acquired_at(&self) -> f64;
    fn session_epoch(&self) -> u64;
    fn acquisition_sequence(&self) -> u64;
    /// `"pid:hwnd"` for a window capture, else the sample's window or source id, else `"unknown"`.
    fn window_id(&self) -> String;
    fn ownership_generation(&self) -> u64 {
        0
    }
    /// (capture_started_at, capture_completed_at, frame_produced_at)
    fn capture_times(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        (None, None, None)
    }
    fn image(&self) -> Result<RgbImage, String>;
    /// `getattr(sample, "geometry", None)`: a window capture's geometry, as its plain value.
    fn geometry(&self) -> Option<Value> {
        None
    }
    /// `getattr(sample, "source_id", None)`.
    fn source_id(&self) -> Option<String> {
        None
    }
    /// The pixels as the diagnostics journal retains them.
    fn diagnostic_source(&self) -> FrameSource;
}

impl Sample for FrameSample {
    fn layout(&self) -> &str {
        &self.layout
    }
    fn acquired_at(&self) -> f64 {
        self.acquired_at
    }
    fn session_epoch(&self) -> u64 {
        self.session_epoch
    }
    fn acquisition_sequence(&self) -> u64 {
        self.acquisition_sequence
    }
    fn window_id(&self) -> String {
        [&self.window_id, &self.source_id].into_iter().find(|id| !id.is_empty()).cloned().unwrap_or_else(|| "unknown".into())
    }
    fn image(&self) -> Result<RgbImage, String> {
        image::open(&self.path).map(|i| i.to_rgb8()).map_err(|e| format!("{}: {e}", self.path.display()))
    }
    fn source_id(&self) -> Option<String> {
        Some(self.source_id.clone())
    }
    fn diagnostic_source(&self) -> FrameSource {
        FrameSource::Saved(self.path.clone())
    }
}

impl Sample for NativeFrame {
    fn layout(&self) -> &str {
        &self.layout
    }
    fn acquired_at(&self) -> f64 {
        self.acquired_at
    }
    fn session_epoch(&self) -> u64 {
        self.session_epoch
    }
    fn acquisition_sequence(&self) -> u64 {
        self.acquisition_sequence
    }
    fn window_id(&self) -> String {
        format!("{}:{}", self.geometry.pid, self.geometry.hwnd)
    }
    fn capture_times(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        (self.capture_started_at, self.capture_completed_at, self.frame_produced_at)
    }
    fn image(&self) -> Result<RgbImage, String> {
        Ok(self.to_image())
    }
    fn geometry(&self) -> Option<Value> {
        Some(self.geometry.to_value())
    }
    fn source_id(&self) -> Option<String> {
        Some(self.source_id.clone())
    }
    fn diagnostic_source(&self) -> FrameSource {
        FrameSource::Native { width: self.width, height: self.height, rgb: Arc::clone(&self.rgb) }
    }
}

impl<T: Sample + ?Sized> Sample for Arc<T> {
    fn layout(&self) -> &str {
        (**self).layout()
    }
    fn acquired_at(&self) -> f64 {
        (**self).acquired_at()
    }
    fn session_epoch(&self) -> u64 {
        (**self).session_epoch()
    }
    fn acquisition_sequence(&self) -> u64 {
        (**self).acquisition_sequence()
    }
    fn window_id(&self) -> String {
        (**self).window_id()
    }
    fn ownership_generation(&self) -> u64 {
        (**self).ownership_generation()
    }
    fn capture_times(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        (**self).capture_times()
    }
    fn image(&self) -> Result<RgbImage, String> {
        (**self).image()
    }
    fn geometry(&self) -> Option<Value> {
        (**self).geometry()
    }
    fn source_id(&self) -> Option<String> {
        (**self).source_id()
    }
    fn diagnostic_source(&self) -> FrameSource {
        (**self).diagnostic_source()
    }
}

pub trait Source: Send {
    type Item: Sample + 'static;
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Self::Item>, String>;
    /// `source.close()`, which the run calls after the worker has stopped.
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// A source the worker reads while its owner keeps a handle to close it after the join
/// (Python's probes hand the worker the source and later call `source.close()` themselves).
impl<S: Source> Source for Arc<Mutex<S>> {
    type Item = S::Item;
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Self::Item>, String> {
        self.lock().unwrap_or_else(|e| e.into_inner()).next_sample(stop_event)
    }
    fn close(&mut self) -> Result<(), String> {
        self.lock().unwrap_or_else(|e| e.into_inner()).close()
    }
}

impl<T: Sample + 'static> Source for Box<dyn Source<Item = T>> {
    type Item = T;
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<T>, String> {
        (**self).next_sample(stop_event)
    }
    fn close(&mut self) -> Result<(), String> {
        (**self).close()
    }
}

/// Where the worker hands each observation (`diagnostics.observation(...)`): a diagnostic run,
/// or `LiveFrameDiagnostics` which also marks the live frame as observed.
pub trait Observations: Send + Sync {
    fn observation(&self, snapshot: &Snapshot, events: Vec<Value>, source: &FrameSource, timings: &Value) -> bool;
}

impl Observations for DiagnosticRun {
    fn observation(&self, snapshot: &Snapshot, events: Vec<Value>, source: &FrameSource, timings: &Value) -> bool {
        DiagnosticRun::observation(self, snapshot, events, source, timings)
    }
}

pub type Recognizer<S> = Box<dyn FnMut(&S) -> Result<RecognitionResult, String> + Send>;

struct Shared {
    error: Option<String>,
    processed: u64,
    end_reason: Option<String>,
    diagnostic_dropped: u64,
    stage: &'static str,
    stage_started: f64,
    durations: Map<String, Value>,
}

/// Owns its thread; decision consumers never trigger or delay recognition.
///
/// Stop is cooperative. Bounded join returns False if an injected source or
/// recognizer has blocked, rather than falsely claiming that it was stopped.
/// Native or model implementations must supply their own operation timeouts.
pub struct RecognitionWorker<S: Source> {
    parts: Option<(S, Recognizer<S::Item>)>,
    pub store: Arc<SnapshotStore>,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub diagnostics: Option<Arc<dyn Observations>>,
    stop: Arc<Event>,
    finished: Arc<Event>,
    thread: Option<JoinHandle<()>>,
    started: bool,
    shared: Arc<Mutex<Shared>>,
}

fn panic_text(panic: Box<dyn std::any::Any + Send>) -> String {
    panic.downcast_ref::<&str>().map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

fn event_value(event: &EventEvidence) -> Value {
    json!({"kind": event.kind, "observed_at": crate::pyjson::float(event.observed_at), "payload": event.payload})
}

impl<S: Source + 'static> RecognitionWorker<S> {
    pub fn new(source: S, recognizer: Recognizer<S::Item>, store: Arc<SnapshotStore>,
               clock: Option<Arc<dyn Fn() -> f64 + Send + Sync>>, diagnostics: Option<Arc<dyn Observations>>) -> Self {
        RecognitionWorker {
            parts: Some((source, recognizer)), store, clock: clock.unwrap_or_else(|| Arc::new(crate::clock::monotonic)),
            diagnostics, stop: Arc::new(Event::new()), finished: Arc::new(Event::new()), thread: None, started: false,
            shared: Arc::new(Mutex::new(Shared {
                error: None, processed: 0, end_reason: None, diagnostic_dropped: 0,
                stage: "not_started", stage_started: crate::clock::monotonic(), durations: Map::new(),
            })),
        }
    }

    pub fn metrics(&self) -> Value {
        let shared = self.shared.lock().unwrap();
        json!({"running": self.running(), "processed": shared.processed, "end_reason": shared.end_reason,
               "error": shared.error, "stage": shared.stage,
               "stage_age_real_seconds": crate::pyjson::float(crate::clock::monotonic() - shared.stage_started),
               "last_durations_real_seconds": shared.durations, "diagnostic_dropped": shared.diagnostic_dropped})
    }

    pub fn error(&self) -> Option<String> {
        self.shared.lock().unwrap().error.clone()
    }

    pub fn processed(&self) -> u64 {
        self.shared.lock().unwrap().processed
    }

    pub fn end_reason(&self) -> Option<String> {
        self.shared.lock().unwrap().end_reason.clone()
    }

    pub fn diagnostic_dropped(&self) -> u64 {
        self.shared.lock().unwrap().diagnostic_dropped
    }

    pub fn source_exhausted(&self) -> bool {
        self.end_reason().as_deref() == Some("source_exhausted")
    }

    pub fn running(&self) -> bool {
        self.started && !self.finished.is_set()
    }

    pub fn start(&mut self) -> Result<(), String> {
        let Some((source, recognizer)) = self.parts.take() else {
            return Err("RecognitionWorker can only be started once".into());
        };
        let run = Run { store: self.store.clone(), clock: self.clock.clone(), diagnostics: self.diagnostics.clone(),
                        stop: self.stop.clone(), shared: self.shared.clone() };
        let finished = self.finished.clone();
        self.started = true;
        self.thread = Some(std::thread::Builder::new().name("bsgo-offline-recognition".into()).spawn(move || {
            run.run(source, recognizer);
            finished.set();
        }).map_err(|e| e.to_string())?);
        Ok(())
    }

    pub fn stop(&self) {
        self.stop.set();
    }

    pub fn join(&mut self, timeout: f64) -> Result<bool, String> {
        if timeout < 0.0 {
            return Err("timeout must be nonnegative".into());
        }
        if self.started && self.finished.wait(Some(timeout)) && let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        Ok(!self.running())
    }
}

struct Run {
    store: Arc<SnapshotStore>,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    diagnostics: Option<Arc<dyn Observations>>,
    stop: Arc<Event>,
    shared: Arc<Mutex<Shared>>,
}

impl Run {
    fn set_stage(&self, stage: &'static str) {
        let mut shared = self.shared.lock().unwrap();
        shared.stage = stage;
        shared.stage_started = crate::clock::monotonic();
    }

    fn observe(&self, snapshot: &Snapshot, events: &[EventEvidence], source: &FrameSource, timings: &Map<String, Value>) {
        if let Some(diagnostics) = &self.diagnostics {
            let accepted = catch_unwind(AssertUnwindSafe(|| {
                diagnostics.observation(snapshot, events.iter().map(event_value).collect(), source, &Value::Object(timings.clone()))
            })).unwrap_or(false);
            if !accepted {
                self.shared.lock().unwrap().diagnostic_dropped += 1;
            }
        }
    }

    fn run<S: Source>(&self, mut source: S, mut recognizer: Recognizer<S::Item>) {
        let mut events = EventDetector::new();
        let mut sequence = self.store.latest().map_or(0, |p| p.sequence);
        let mut sample: Option<S::Item> = None;
        let mut stage = "source";
        let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
            while !self.stop.is_set() {
                stage = "source";
                self.set_stage(stage);
                let source_started = crate::clock::monotonic();
                sample = source.next_sample(&self.stop)?;
                let source_elapsed = crate::clock::monotonic() - source_started;
                if self.stop.is_set() {
                    self.shared.lock().unwrap().end_reason = Some("cancelled".into());
                    break;
                }
                let Some(current) = &sample else {
                    self.shared.lock().unwrap().end_reason = Some("source_exhausted".into());
                    break;
                };
                stage = "recognizer";
                self.set_stage(stage);
                let recognition_started = crate::clock::monotonic();
                let result = recognizer(current)?;
                let recognition_elapsed = crate::clock::monotonic() - recognition_started;
                if self.stop.is_set() {
                    self.shared.lock().unwrap().end_reason = Some("cancelled".into());
                    break;
                }
                sequence += 1;
                stage = "publish";
                self.set_stage(stage);
                let mut snapshot = Snapshot::new(sequence, current.session_epoch(), current.acquisition_sequence(),
                    current.acquired_at(), (self.clock)(), current.layout(), result.frame_size, result.fields);
                snapshot.healthy = result.healthy;
                snapshot.reason = result.reason;
                snapshot.window_id = current.window_id();
                snapshot.ownership_generation = current.ownership_generation();
                (snapshot.capture_started_at, snapshot.capture_completed_at, snapshot.frame_produced_at) = current.capture_times();
                let snapshot = snapshot.validate().map_err(|e| e.to_string())?;
                let found = events.update(&snapshot);
                self.store.publish(snapshot.clone(), found.clone()).map_err(|e| e.to_string())?;
                let durations: Map<String, Value> = [("source_wait_and_capture", source_elapsed), ("recognition", recognition_elapsed)]
                    .into_iter().map(|(k, v)| (k.to_string(), crate::pyjson::float(v))).collect();
                {
                    let mut shared = self.shared.lock().unwrap();
                    shared.processed += 1;
                    shared.durations = durations.clone();
                }
                self.observe(&snapshot, &found, &current.diagnostic_source(), &durations);
            }
            let mut shared = self.shared.lock().unwrap();
            if shared.end_reason.is_none() {
                shared.end_reason = Some("cancelled".into());
            }
            Ok(())
        })).unwrap_or_else(|panic| Err(panic_text(panic)));
        if let Err(message) = outcome {
            self.fault(stage, &message, sample.as_ref(), sequence);
        }
        self.set_stage("ended");
    }

    fn fault<T: Sample>(&self, stage: &'static str, message: &str, sample: Option<&T>, sequence: u64) {
        let error = format!("{stage}_failure: {message}");
        {
            let mut shared = self.shared.lock().unwrap();
            shared.error = Some(error.clone());
            shared.end_reason = Some(format!("{stage}_failure"));
        }
        let now = (self.clock)();
        let previous = self.store.latest();
        // Fault publication invalidates every currently available field. An
        // error is never a fresh copy of the previous numeric observation.
        let mut names: Vec<String> = HUD_FIELDS.iter().map(|s| s.to_string()).collect();
        if let Some(previous) = &previous {
            names.extend(previous.fields.keys().filter(|k| !HUD_FIELDS.contains(&k.as_str())).cloned());
        }
        let fields = names.into_iter()
            .map(|name| (name, FieldValue::invalid(now, Some(&error)).expect("finite clock"))).collect();
        let mut fault = Snapshot::new(
            previous.as_ref().map_or(sequence, |p| p.sequence) + 1,
            sample.map(|s| s.session_epoch()).or(previous.as_ref().map(|p| p.session_epoch)).unwrap_or(0),
            sample.map(|s| s.acquisition_sequence()).or(previous.as_ref().map(|p| p.acquisition_sequence)).unwrap_or(0),
            sample.map(|s| s.acquired_at()).or(previous.as_ref().map(|p| p.acquired_at)).unwrap_or(now),
            now,
            &sample.map(|s| s.layout().to_string()).or(previous.as_ref().map(|p| p.layout.clone())).unwrap_or("unknown".into()),
            previous.as_ref().map_or((0, 0), |p| p.frame_size), fields);
        fault.healthy = false;
        fault.reason = Some(error.clone());
        fault.window_id = previous.as_ref().map_or("unknown".into(), |p| p.window_id.clone());
        fault.ownership_generation = previous.as_ref().map_or(0, |p| p.ownership_generation);
        if self.store.publish(fault.clone(), Vec::new()).is_ok() {
            let source = match sample {
                Some(s) if stage == "recognizer" => s.diagnostic_source(),
                _ => FrameSource::Unavailable,
            };
            self.observe(&fault, &[], &source, &Map::new());
        }
    }
}

/// Load shared measured fonts without constructing a feature recognizer.
pub fn load_hud_reader(profile: &str, source_frame_size: Option<(u32, u32)>) -> Result<HudReader, String> {
    HudReader::new(profile, if profile == "restart-20261001" && source_frame_size == Some((3840, 2160)) { "box_3840_to_2560" } else { "native" })
}

/// Read the configured HUD profile; never infer profile from successful OCR.
pub struct HudRecognizer {
    pub reader: HudReader,
    pub profile: String,
    pub source_frame_size: Option<(u32, u32)>,
    pub ship_telemetry: Option<ShipTelemetryReader>,
    pub stationary_scan: Option<StationaryScanReader>,
}

impl HudRecognizer {
    pub fn new(profile: &str, source_frame_size: Option<(u32, u32)>) -> Result<Self, String> {
        if !matches!(source_frame_size, None | Some((3840, 2160))) {
            return Err("unsupported_source_frame_size".into());
        }
        if profile == "largehud-20261003" && source_frame_size.is_some() {
            return Err("large_hud_requires_native_pixels".into());
        }
        let reader = load_hud_reader(profile, source_frame_size)?;
        let (ship_telemetry, stationary_scan) = match (profile == "largehud-20261003").then(|| reader.large()).flatten() {
            Some(large) => (Some(ShipTelemetryReader::new(large.clone())), Some(StationaryScanReader::new(large.clone()))),
            None => (None, None),
        };
        Ok(HudRecognizer { reader, profile: profile.into(), source_frame_size, ship_telemetry, stationary_scan })
    }

    pub fn recognize(&self, sample: &dyn Sample) -> Result<RecognitionResult, String> {
        let at = sample.acquired_at();
        let invalid = |reason: &str| FieldValue::invalid(at, Some(reason)).map_err(|e| e.to_string());
        if sample.layout() != self.profile {
            let fields = HUD_FIELDS.iter().map(|name| Ok((name.to_string(), invalid("layout_profile_mismatch")?)))
                .collect::<Result<_, String>>()?;
            return Ok(RecognitionResult { frame_size: (0, 0), fields, healthy: false, reason: Some("layout_profile_mismatch".into()) });
        }
        let mut image = sample.image()?;
        let source_size = image.dimensions();
        let converted = self.source_frame_size == Some(source_size);
        if converted {
            // The 4K HUD's thin decimal dot loses one pixel with Lanczos.
            // Area averaging preserved the complete 3x3 dot on all six
            // retained stationary frames from the first 4K run.
            image = pil::resize_rgb(&image, 2560, 1440, Filter::Box);
        }
        // HudReader captured_at uses a wall clock. Keep monotonic freshness in
        // the shared-state layer, instead of feeding it a different time domain.
        let raw = self.reader.read(&image, None);
        let mut fields = IndexMap::new();
        let empty = Value::Object(Map::new());
        let uncertainty = raw.get("ocr_uncertainty").unwrap_or(&empty);
        let size_ok = image.dimensions() == (2560, 1440) && source_size == self.source_frame_size.unwrap_or((2560, 1440));
        let selected = raw.get("asteroid_selected").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false)));
        for name in HUD_FIELDS {
            if ["target_current_hp", "hull_current", "hull_max"].contains(&name) && self.profile != "largehud-20261003" {
                fields.insert(name.to_string(), invalid(&format!("mining_recognizer_not_validated:{name}"))?);
                continue;
            }
            let value = raw.get(name).cloned().unwrap_or(Value::Null);
            let field = if size_ok && !value.is_null() {
                FieldValue::new(value, at).map_err(|e| e.to_string())?
            } else {
                let recorded = uncertainty.get(name).and_then(|u| u.get("reason")).and_then(Value::as_str).filter(|r| !r.is_empty());
                let reason = if !size_ok { "layout_size_mismatch" } else if let Some(r) = recorded { r }
                    else if ["target_identity", "target_portrait", "target_max_hp", "target_current_hp"].contains(&name) && !selected {
                        "asteroid_title_not_verified"
                    } else { "unreadable_or_absent" };
                invalid(reason)?
            };
            fields.insert(name.to_string(), field);
        }
        // False asteroid_selected is a valid classification, not an OCR fault.
        // Invalid numeric fields remain unknown while their rejection evidence
        // remains available for contextual consumers.
        let mut evidence = Map::new();
        evidence.insert("reasons".into(), raw.get("reasons").cloned().unwrap_or(json!([])));
        evidence.insert("uncertainty".into(), uncertainty.clone());
        for name in ["distance_confidence", "speed_confidence", "target_hp_confidence"] {
            evidence.insert(name.into(), raw.get(name).cloned().unwrap_or(Value::Null));
        }
        evidence.insert("calibration_profile".into(), json!(self.profile));
        evidence.insert("calibration_validation".into(), raw.get("calibration_validation").cloned().unwrap_or(json!("existing_profile")));
        evidence.insert("source_frame_size".into(), json!([source_size.0, source_size.1]));
        evidence.insert("recognition_frame_size".into(), json!([image.width(), image.height()]));
        evidence.insert("resampling".into(), json!(if converted { "box_3840_to_2560" } else { "none" }));
        evidence.insert("resampling_validation".into(), json!(if converted { "experimental_unvalidated" } else { "native_profile_size" }));
        fields.insert("ocr_evidence".into(), FieldValue::new(Value::Object(evidence), at).map_err(|e| e.to_string())?);
        if let Some(reader) = &self.ship_telemetry {
            fields.insert("ship_telemetry".into(), FieldValue::new(Value::Object(reader.read(&image)), at).map_err(|e| e.to_string())?);
        }
        if let Some(reader) = &self.stationary_scan && !converted {
            let selected_asteroid = raw.get("asteroid_selected") == Some(&Value::Bool(true));
            fields.insert("stationary_scan_evidence".into(),
                          FieldValue::new(Value::Object(reader.read(&image, selected_asteroid)), at).map_err(|e| e.to_string())?);
        }
        Ok(RecognitionResult { frame_size: source_size, fields, healthy: size_ok,
                               reason: (!size_ok).then(|| "layout_size_mismatch".into()) })
    }
}
