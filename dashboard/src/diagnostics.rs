//! Bounded diagnostic run package. Disk and image writes stay off control workers
//! (`diagnostics.py`).
//!
//! Deviations:
//! - `source_manifest` hashes the Rust sources (`dashboard/src/*.rs`) in place of the Python
//!   modules (`bsgo_offline/*.py`, `hud-reader/hud_reader.py`, `large_hud_reader.py`), which are
//!   deleted after the port; it keeps hashing the calibration/data files under their old keys.
//! - The run's collaborators (recognition worker, coordinator, input backend, dispatcher) are
//!   traits; frame sources are `FrameSource` (native RGB, a saved file, or no pixels).
//! - Native frames are PNG-encoded by the `image` crate, not Pillow: the same pixels, other bytes.
//! - serde_json values cannot hold NaN or infinities, so `finite_observation_value` always
//!   finds a value finite; the `nonfinite_observation_value` reason cannot arise here.
//! - A non-string terminal reason is written into the execution status as Python's `str()`.

use crate::execution_status::{ExecutionStatus, Update, utc_iso};
use crate::pyjson::{self, Options, py_str};
use crate::state::{Snapshot, SnapshotStore};
use crate::sync::Event;
use crate::trace::TraceJournal;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Derived selected-scan display fields: unknown is their normal state whenever no world
/// label/scan texture is visible (for example a distant rock), not a rejected read.
/// Archiving them saved every frame, about 1 GB per 5 minutes live.
pub const DISPLAY_ONLY_FIELDS: [&str; 2] = ["selected_marker_scan_state", "selected_scan_resource"];
/// Fields that do not apply at this client size: no read was attempted. Live, every frame of
/// a 4K scan pass was archived as failed for hud_layout's "measured_hud_scale".
pub const NOT_APPLICABLE: [&str; 2] = ["measured_hud_scale", "native_client_size_required"];

const PRETTY: Options = Options { ensure_ascii: true, allow_nan: false, indent: Some(2) };

/// Actual rejected image reads, excluding declared unimplemented fields.
pub fn recognition_failures(snapshot: &Snapshot) -> IndexMap<String, String> {
    let mut reasons: IndexMap<String, String> = snapshot.fields.iter().filter(|(name, field)| !field.valid
        && !DISPLAY_ONLY_FIELDS.contains(&name.as_str())
        && !field.reason.as_deref().is_some_and(|r| NOT_APPLICABLE.contains(&r))
        && !field.reason.as_deref().unwrap_or("").starts_with("mining_recognizer_not_validated:"))
        .map(|(name, field)| (name.clone(), field.reason.clone().filter(|r| !r.is_empty()).unwrap_or_else(|| "invalid_image_read".into())))
        .collect();
    // An explicitly absent asteroid panel is a valid classification, not a failed attempt
    // to recognize its identity/portrait/HP.
    if snapshot.fields.get("asteroid_selected").is_some_and(|f| f.valid && f.value == Value::Bool(false)) {
        reasons.retain(|_, reason| reason != "asteroid_title_not_verified");
    }
    if !snapshot.healthy {
        reasons.insert("observation".into(), snapshot.reason.clone().filter(|r| !r.is_empty())
            .unwrap_or_else(|| "unhealthy_image_observation".into()));
    }
    reasons
}

/// `json.dumps(plain(payload), indent=2, allow_nan=False)` through a temporary file.
pub fn write_json(path: &Path, payload: &Value) -> Result<(), String> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    let text = pyjson::dumps(payload, PRETTY).map_err(|e| format!("ValueError: {e}"))?;
    fs::write(&temporary, text).map_err(|e| format!("OSError: {e}"))?;
    // A Windows reader can briefly deny replacement while its file handle is open. Retry
    // on the writer/sampler only; capture and control never call it.
    for attempt in 0..5 {
        match fs::rename(&temporary, path) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("PermissionError: {error}")),
        }
    }
    Ok(())
}

/// Malformed numeric reads stay unknown and cannot break status cleanup.
pub fn finite_observation_value(value: &Value) -> (Value, bool) {
    match value {
        Value::Number(n) if n.as_f64().is_some_and(|v| !v.is_finite()) => (Value::Null, false),
        Value::Object(items) => {
            let rows: Vec<(String, (Value, bool))> = items.iter().map(|(k, v)| (k.clone(), finite_observation_value(v))).collect();
            let finite = rows.iter().all(|(_, (_, ok))| *ok);
            (Value::Object(rows.into_iter().map(|(k, (v, _))| (k, v)).collect()), finite)
        }
        Value::Array(items) => {
            let rows: Vec<(Value, bool)> = items.iter().map(finite_observation_value).collect();
            let finite = rows.iter().all(|(_, ok)| *ok);
            (Value::Array(rows.into_iter().map(|(v, _)| v).collect()), finite)
        }
        other => (other.clone(), true),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// `type(v) is int` (bools excluded).
fn is_int(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

/// Keep the terminal journal event bounded; report.json holds the full result.
pub fn terminal_result_summary(result: &Value) -> Value {
    let Some(result) = result.as_object() else { return json!({"available": !result.is_null()}) };
    let mut summary = Map::new();
    for name in ["state", "reason", "mining_ready", "final_stop_observed", "cancel_requested", "brake_reason",
                 "scan_effect_verified", "selection_effect_verified", "firing_effect_verified"] {
        let value = result.get(name).cloned().unwrap_or(Value::Null);
        match &value {
            Value::String(s) => {
                summary.insert(name.into(), json!(truncate(s, 512)));
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {
                summary.insert(name.into(), value);
            }
            _ => {}
        }
    }
    if let Some(rejection) = result.get("first_rejection").and_then(Value::as_object) {
        let mut compact = Map::new();
        for name in ["observation_sequence", "acquisition_sequence", "snapshot_healthy"] {
            let value = rejection.get(name).cloned().unwrap_or(Value::Null);
            if is_int(&value) || value.is_boolean() || value.is_null() {
                compact.insert(name.into(), value);
            }
        }
        for name in ["read_error", "image_reference", "sidecar_reference", "snapshot_reason"] {
            match rejection.get(name).unwrap_or(&Value::Null) {
                Value::String(s) => {
                    compact.insert(name.into(), json!(truncate(s, 256)));
                }
                Value::Null => {
                    compact.insert(name.into(), Value::Null);
                }
                _ => {}
            }
        }
        if let Some(fields) = rejection.get("fields").and_then(Value::as_object) {
            let mut out = Map::new();
            for (name, field) in fields.iter().take(8) {
                let Some(field) = field.as_object() else { continue };
                let mut row = Map::new();
                for key in ["present", "valid", "fresh"] {
                    if let Some(flag) = field.get(key).filter(|v| v.is_boolean()) {
                        row.insert(key.into(), flag.clone());
                    }
                }
                match field.get("reason").unwrap_or(&Value::Null) {
                    Value::String(s) => {
                        row.insert("reason".into(), json!(truncate(s, 160)));
                    }
                    Value::Null => {
                        row.insert("reason".into(), Value::Null);
                    }
                    _ => {}
                }
                out.insert(truncate(name, 48), Value::Object(row));
            }
            compact.insert("fields".into(), Value::Object(out));
        }
        summary.insert("first_rejection".into(), Value::Object(compact));
    }
    Value::Object(summary)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// `git rev-parse HEAD` within two seconds, else "unknown".
fn revision(root: &Path) -> String {
    let child = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root)
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn();
    let Ok(mut child) = child else { return "unknown".into() };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut out = String::new();
                use std::io::Read;
                let _ = child.stdout.take().map(|mut s| s.read_to_string(&mut out));
                return out.trim().to_string();
            }
            Ok(Some(_)) | Err(_) => return "unknown".into(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                return "unknown".into();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Startup code identity: the git revision plus hashes of the sources and calibration data.
pub fn source_manifest() -> Result<Value, String> {
    let root = crate::fixtures::repo_root();
    let mut sources = Map::new();
    let hash = |path: &Path| fs::read(path).map(|b| sha256_hex(&b)).map_err(|e| format!("FileNotFoundError: {e}: {}", path.display()));
    let src = root.join("dashboard").join("src");
    let mut names: Vec<String> = fs::read_dir(&src).map_err(|e| format!("OSError: {e}"))?.filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string)).filter(|n| n.ends_with(".rs")).collect();
    names.sort_by_key(|n| n.to_lowercase());
    for name in names {
        sources.insert(format!("dashboard/src/{name}"), json!(hash(&src.join(&name))?));
    }
    sources.insert("bsgo_offline/ship-telemetry-calibration.json".into(),
                   json!(hash(&root.join("tools/offline-bot/bsgo_offline/ship-telemetry-calibration.json"))?));
    for name in ["templates.json", "restart-calibration.json", "largehud-calibration.json"] {
        sources.insert(format!("hud-reader/{name}"), json!(hash(&root.join("tools/hud-reader").join(name))?));
    }
    Ok(json!({"code_revision": revision(&root), "source_sha256": sources,
              "source_identity": "startup file hashes; revision alone may omit working edits"}))
}

/// Pixels a frame can be retained from.
#[derive(Debug, Clone)]
pub enum FrameSource {
    /// Immutable native RGB bytes (`width * height * 3`).
    Native { width: u32, height: u32, rgb: Arc<Vec<u8>> },
    /// A saved image file (replay); copied, labeled as a source copy.
    Saved(PathBuf),
    /// The source has no pixels.
    Unavailable,
}

pub trait Worker: Send + Sync {
    fn metrics(&self) -> Value;
}

pub trait Coordinator: Send + Sync {
    fn read_status(&self) -> Value;
    fn read_preflight(&self, capabilities: Option<&Value>) -> Value;
    /// `coordinator.executor.telemetry_stats()`.
    fn action_stats(&self) -> Value;
}

pub trait InputRequests: Send + Sync {
    /// Plain input request records, oldest first.
    fn records(&self) -> Vec<Value>;
    fn pending_requests(&self) -> u64;
    fn history_stats(&self) -> Value;
}

pub trait Deliveries: Send + Sync {
    /// Plain insertion records, oldest first; the error is shown as the read error.
    fn deliveries(&self) -> Result<Vec<Value>, String>;
}

struct Queued {
    reference: Map<String, Value>,
    source: FrameSource,
    snapshot: Snapshot,
}

#[derive(Default)]
struct Frames {
    queue: VecDeque<Queued>,
    closing: bool,
    finished: bool,
    accepted: u64,
    written: u64,
    dropped: u64,
    skipped: u64,
    unavailable: u64,
    routine_accepted: u64,
    failed_observed: u64,
    failed_accepted: u64,
    failed_written: u64,
    failed_dropped: u64,
    failed_skipped: u64,
    frame_error: Option<String>,
    journal_dropped: u64,
    last_retained_frame: Option<Value>,
    control_status: Option<Value>,
    status_errors: u64,
    status_error: Option<String>,
}

#[derive(Default)]
struct Attached {
    worker: Option<Arc<dyn Worker>>,
    store: Option<Arc<SnapshotStore>>,
    coordinator: Option<Arc<dyn Coordinator>>,
    backend: Option<Arc<dyn InputRequests>>,
    dispatcher: Option<Arc<dyn Deliveries>>,
    capabilities: Option<Value>,
    event_cursor: u64,
}

/// Owns a journal, bounded frame writer and independent live status sampler. Native frames
/// carry immutable RGB bytes; enqueueing one neither encodes an image nor touches disk.
/// Budget skips, backpressure and writer errors are distinct and visible. Use a new directory.
pub struct DiagnosticRun {
    pub directory: PathBuf,
    pub report_filename: String,
    pub manifest: Value,
    pub journal: TraceJournal,
    pub execution: ExecutionStatus,
    pub frame_capacity: usize,
    pub max_frames: Option<u64>,
    pub max_failed_frames: Option<u64>,
    pub max_frame_bytes: u64,
    status_interval: f64,
    frames: Mutex<Frames>,
    wake: Condvar,
    writer_done: Condvar,
    status_lock: Mutex<()>,
    attached: Mutex<Attached>,
    sampler_stop: Event,
    sampler_alive: Arc<AtomicBool>,
    sampler: Mutex<Option<JoinHandle<()>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

/// `DiagnosticRun(...)`'s keyword settings, with Python's defaults.
#[derive(Debug, Clone)]
pub struct Settings {
    pub frame_capacity: usize,
    pub max_frames: Option<u64>,
    pub max_failed_frames: Option<u64>,
    pub max_frame_bytes: u64,
    pub status_interval: f64,
    pub report_filename: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { frame_capacity: 3, max_frames: Some(64), max_failed_frames: Some(32), max_frame_bytes: 32 * 1024 * 1024,
                   status_interval: 0.5, report_filename: "report.json".into() }
    }
}

fn observed_event(event: &crate::events::ObservedEvent) -> Value {
    json!({"sequence": event.sequence, "context": event.context.plain(), "acquisition_sequence": event.acquisition_sequence,
           "observed_at": pyjson::float(event.observed_at), "kind": event.kind, "payload": event.payload})
}

impl DiagnosticRun {
    pub fn new(directory: &Path, mode: &str, configuration: &Value, settings: Settings) -> Result<Arc<Self>, String> {
        if settings.frame_capacity < 1 {
            return Err("frame_capacity".into());
        }
        if settings.max_frame_bytes < 1 {
            return Err("max_frame_bytes".into());
        }
        if settings.max_frames == Some(0) {
            return Err("max_frames".into());
        }
        if settings.max_failed_frames == Some(0) {
            return Err("max_failed_frames".into());
        }
        if !(settings.status_interval > 0.0 && settings.status_interval <= 60.0) {
            return Err("status_interval".into());
        }
        if !["report.json", "diagnostics-report.json"].contains(&settings.report_filename.as_str()) {
            return Err("report_filename".into());
        }
        fs::create_dir_all(directory).map_err(|e| format!("OSError: {e}"))?;
        let directory = crate::trace::resolved(directory).map_err(|e| format!("OSError: {e}"))?;
        if fs::read_dir(&directory).map_err(|e| format!("OSError: {e}"))?.next().is_some() {
            return Err("diagnostic_directory_must_be_empty".into());
        }
        let mut manifest = Map::new();
        manifest.insert("schema_version".into(), json!(1));
        manifest.insert("mode".into(), json!(mode));
        manifest.insert("synthetic".into(), json!(mode.starts_with("synthetic_") || configuration.get("synthetic") == Some(&json!(true))));
        manifest.insert("started_utc".into(), json!(utc_iso()));
        manifest.insert("configuration".into(), configuration.clone());
        for (key, value) in source_manifest()?.as_object().unwrap() {
            manifest.insert(key.clone(), value.clone());
        }
        manifest.insert("retention".into(), json!({"frame_queue_capacity": settings.frame_capacity, "max_frames": settings.max_frames,
            "failed_recognition_frames": settings.max_failed_frames, "failed_recognition_format": "raw pixels and JSON sidecar",
            "max_frame_bytes": settings.max_frame_bytes, "status_interval_real_seconds": pyjson::float(settings.status_interval)}));
        manifest.insert("time_domains".into(), json!({"observations": "component control clock", "worker_durations": "real monotonic",
                                                      "utc": "wall clock"}));
        manifest.insert("lifecycle".into(), json!("started; report.json confirms finalized shutdown"));
        let manifest = Value::Object(manifest);
        write_json(&directory.join("manifest.json"), &manifest)?;
        let journal = TraceJournal::with_defaults(&directory.join("trace"))?;
        let run = Arc::new(DiagnosticRun {
            directory, report_filename: settings.report_filename, manifest, journal, execution: ExecutionStatus::new(),
            frame_capacity: settings.frame_capacity, max_frames: settings.max_frames, max_failed_frames: settings.max_failed_frames,
            max_frame_bytes: settings.max_frame_bytes, status_interval: settings.status_interval,
            frames: Mutex::new(Frames::default()), wake: Condvar::new(), writer_done: Condvar::new(), status_lock: Mutex::new(()),
            attached: Mutex::new(Attached::default()), sampler_stop: Event::new(), sampler_alive: Arc::new(AtomicBool::new(false)),
            sampler: Mutex::new(None), writer: Mutex::new(None),
        });
        let writer = { let run = run.clone(); std::thread::Builder::new().name("bsgo-frame-writer".into()).spawn(move || run.write_frames()) }
            .map_err(|e| format!("RuntimeError: {e}"))?;
        *run.writer.lock().unwrap() = Some(writer);
        Ok(run)
    }

    fn frames(&self) -> std::sync::MutexGuard<'_, Frames> {
        self.frames.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn submit(&self, event: &Value) -> bool {
        let accepted = self.journal.submit(event);
        if !accepted {
            self.frames().journal_dropped += 1;
        }
        accepted
    }

    pub fn attach(self: &Arc<Self>, worker: Option<Arc<dyn Worker>>, store: Option<Arc<SnapshotStore>>,
                  coordinator: Option<Arc<dyn Coordinator>>, backend: Option<Arc<dyn InputRequests>>,
                  capabilities: Option<Value>) -> Result<(), String> {
        let mut sampler = self.sampler.lock().unwrap();
        if sampler.is_some() || self.frames().closing {
            return Err("diagnostics_already_attached_or_closed".into());
        }
        {
            let mut attached = self.attached.lock().unwrap();
            (attached.worker, attached.store, attached.coordinator, attached.backend) = (worker, store, coordinator, backend);
            attached.capabilities = capabilities;
        }
        let run = self.clone();
        self.sampler_alive.store(true, Ordering::SeqCst);
        *sampler = Some(std::thread::Builder::new().name("bsgo-status-sampler".into()).spawn(move || run.sample_status())
            .map_err(|e| format!("RuntimeError: {e}"))?);
        Ok(())
    }

    pub fn frame_stats(&self) -> Value {
        let f = self.frames();
        let writer_running = !f.finished;
        json!({"accepted": f.accepted, "written": f.written, "pending": f.queue.len(), "unwritten": f.accepted - f.written,
            "dropped": f.dropped, "budget_skipped": f.skipped, "pixels_unavailable": f.unavailable,
            "queue_capacity": self.frame_capacity, "max_frames": self.max_frames, "error": f.frame_error,
            "writer_running": writer_running,
            "failed_recognition": {"observed": f.failed_observed, "accepted": f.failed_accepted, "written": f.failed_written,
                "missing": f.failed_observed - f.failed_written - f.failed_skipped, "dropped": f.failed_dropped,
                "budget_skipped": f.failed_skipped, "count_budget": self.max_failed_frames,
                "complete": f.finished && f.failed_observed == f.failed_written + f.failed_skipped && f.frame_error.is_none()},
            // A routine frame past `max_frames` is skipped by choice, not lost: it does not make
            // the run incomplete (live, scan passes kept 640 frames each to stay complete).
            "write_complete": f.finished && f.accepted == f.written && f.dropped == 0 && f.frame_error.is_none()})
    }

    /// Expose insertion records to the sampler, without altering delivery.
    pub fn attach_dispatcher(&self, dispatcher: Arc<dyn Deliveries>) {
        self.attached.lock().unwrap().dispatcher = Some(dispatcher);
    }

    pub fn update_execution(&self, update: Update) {
        self.execution.update(update);
    }

    /// Publish a caller's explicit control contract; never attach a controller.
    pub fn set_control_status(&self, values: &Value) {
        self.frames().control_status = Some(values.clone());
    }

    pub fn observation_status(&self, snapshot: Option<&Snapshot>, now: f64) -> Value {
        observation_status(&self.manifest, snapshot, now)
    }

    fn retain_frame(&self, snapshot: &Snapshot, source: &FrameSource) -> Value {
        let failures = recognition_failures(snapshot);
        let mut reference = Map::new();
        reference.insert("observation_sequence".into(), json!(snapshot.sequence));
        reference.insert("acquisition_sequence".into(), json!(snapshot.acquisition_sequence));
        reference.insert("context".into(), snapshot.context().plain());
        reference.insert("recognition_failures".into(), Value::Object(failures.iter().map(|(k, v)| (k.clone(), json!(v))).collect()));
        let with = |reference: &Map<String, Value>, extra: Value| {
            let mut out = reference.clone();
            out.extend(extra.as_object().unwrap().clone());
            Value::Object(out)
        };
        let failed = !failures.is_empty();
        let mut f = self.frames();
        f.failed_observed += failed as u64;
        let native = matches!(source, FrameSource::Native { .. });
        if matches!(source, FrameSource::Unavailable) {
            f.unavailable += 1;
            return with(&reference, json!({"state": "unavailable", "reason": "source_has_no_pixels"}));
        }
        let folder = if failed { "failed-recognition" } else { "frames" };
        let relative = format!("{folder}/observation-{:08}.{}", snapshot.sequence, if native { "png" } else { "source" });
        let (state, reason) = if f.closing || f.frame_error.is_some() || f.queue.len() >= self.frame_capacity {
            f.dropped += 1;
            ("dropped", "frame_writer_unavailable_or_queue_full")
        } else if !failed && self.max_frames.is_some_and(|m| f.routine_accepted >= m) {
            f.skipped += 1;
            ("skipped", "frame_retention_budget")
        } else if failed && self.max_failed_frames.is_some_and(|m| f.failed_accepted >= m) {
            f.failed_skipped += 1;
            return with(&reference, json!({"state": "skipped", "reason": "failed_frame_retention_budget"}));
        } else if let FrameSource::Native { rgb, .. } = source
            && rgb.len() as u64 > self.max_frame_bytes {
            f.dropped += 1;
            ("dropped", "frame_byte_limit")
        } else {
            f.accepted += 1;
            f.failed_accepted += failed as u64;
            f.routine_accepted += (!failed) as u64;
            reference.insert("path".into(), json!(relative));
            reference.insert("provenance".into(), json!(if native { "native_rgb" } else { "saved_source_copy" }));
            f.queue.push_back(Queued { reference: reference.clone(), source: source.clone(), snapshot: snapshot.clone() });
            self.wake.notify_one();
            return with(&reference, json!({"state": "queued"}));
        };
        if failed {
            f.failed_dropped += 1;
        }
        with(&reference, json!({"state": state, "reason": reason}))
    }

    /// Journal one observation with its frame retention; `events` are the caller's plain
    /// events, replaced by the store's new events once a store is attached.
    pub fn observation(&self, snapshot: &Snapshot, events: Vec<Value>, source: &FrameSource, timings: &Value) -> bool {
        let frame = self.retain_frame(snapshot, source);
        let events = {
            let mut attached = self.attached.lock().unwrap();
            match attached.store.clone() {
                Some(store) => match store.read(attached.event_cursor) {
                    Ok(view) => {
                        attached.event_cursor = view.events.next_cursor;
                        view.events.events.iter().map(observed_event).collect()
                    }
                    Err(_) => events,
                },
                None => events,
            }
        };
        self.submit(&json!({"event": "observation", "snapshot": snapshot.plain(), "observed_events": events, "frame": frame,
                            "durations_real_seconds": timings}))
    }

    fn write_one(&self, item: &Queued) -> Result<(), String> {
        let path = item.reference["path"].as_str().unwrap().to_string();
        let target = self.directory.join(&path);
        match &item.source {
            FrameSource::Native { width, height, rgb } => {
                let image = image::RgbImage::from_raw(*width, *height, rgb.as_ref().clone())
                    .ok_or("ValueError: not enough image data")?;
                image.save_with_format(&target, image::ImageFormat::Png).map_err(|e| format!("OSError: {e}"))?;
            }
            FrameSource::Saved(source) => {
                // Reject huge files on the writer, never on the capture worker.
                if fs::metadata(source).map_err(|e| format!("FileNotFoundError: {e}"))?.len() > self.max_frame_bytes {
                    return Err("ValueError: saved_frame_byte_limit".into());
                }
                fs::copy(source, &target).map_err(|e| format!("OSError: {e}"))?;
            }
            FrameSource::Unavailable => unreachable!("unavailable sources are never queued"),
        }
        let digest = sha256_hex(&fs::read(&target).map_err(|e| format!("OSError: {e}"))?);
        let mut retained = Map::new();
        retained.insert("event".into(), json!("frame_retained"));
        retained.extend(item.reference.clone());
        retained.insert("sha256".into(), json!(digest));
        let failed = item.reference["recognition_failures"].as_object().is_some_and(|f| !f.is_empty());
        if failed {
            let sidecar = target.with_extension("json");
            let mut payload = Map::new();
            payload.insert("run_id".into(), json!(self.journal.run_id));
            payload.insert("saved_utc".into(), json!(utc_iso()));
            payload.extend(retained.clone());
            payload.insert("snapshot".into(), item.snapshot.plain());
            payload.insert("source_sha256".into(), self.manifest["source_sha256"].clone());
            write_json(&sidecar, &Value::Object(payload))?;
            // str(Path.relative_to(...)): the platform's separator.
            let relative = Path::new(&path).with_extension("json");
            retained.insert("sidecar".into(), json!(relative.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
        {
            let mut f = self.frames();
            f.written += 1;
            f.failed_written += failed as u64;
            let mut last = retained.clone();
            last.insert("state".into(), json!("written"));
            f.last_retained_frame = Some(Value::Object(last));
        }
        self.submit(&Value::Object(retained));
        Ok(())
    }

    fn write_frames(&self) {
        let result = (|| -> Result<(), String> {
            for folder in ["frames", "failed-recognition"] {
                fs::create_dir(self.directory.join(folder)).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("FileExistsError: {e}")
                } else {
                    format!("OSError: {e}")
                })?;
            }
            loop {
                let item = {
                    let mut f = self.frames();
                    while f.queue.is_empty() && !f.closing {
                        f = self.wake.wait(f).unwrap_or_else(|e| e.into_inner());
                    }
                    match f.queue.pop_front() {
                        Some(item) => item,
                        None => break,
                    }
                };
                self.write_one(&item)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.frames().frame_error = Some(error.clone());
            self.submit(&json!({"event": "frame_writer_failure", "reason": error}));
        }
        self.frames().finished = true;
        self.writer_done.notify_all();
    }

    pub fn read_status(&self) -> Value {
        let attached = {
            let a = self.attached.lock().unwrap();
            (a.store.clone(), a.backend.clone(), a.dispatcher.clone(), a.coordinator.clone(), a.worker.clone(), a.capabilities.clone())
        };
        let (store, backend, dispatcher, coordinator, worker, capabilities) = attached;
        let snapshot = store.as_ref().and_then(|s| s.latest());
        let requests = backend.as_ref().map(|b| b.records()).unwrap_or_default();
        let (deliveries, delivery_error) = match dispatcher.as_ref().map(|d| d.deliveries()) {
            None => (Vec::new(), None),
            Some(Ok(rows)) => (rows, None),
            Some(Err(error)) => (Vec::new(), Some(error)),
        };
        let (retained, control, journal_dropped, status_errors, status_error) = {
            let f = self.frames();
            (f.last_retained_frame.clone(), f.control_status.clone(), f.journal_dropped, f.status_errors, f.status_error.clone())
        };
        let mut out = Map::new();
        out.insert("run_id".into(), json!(self.journal.run_id));
        out.insert("mode".into(), self.manifest["mode"].clone());
        out.insert("sampled_utc".into(), json!(utc_iso()));
        out.insert("sampled_monotonic".into(), pyjson::float(crate::clock::monotonic()));
        out.insert("execution".into(), self.execution.read(requests.last().cloned(), deliveries.last().cloned()));
        out.insert("observation".into(), observation_status(&self.manifest, snapshot.as_deref(), crate::clock::monotonic()));
        out.insert("last_retained_frame".into(), retained.unwrap_or(Value::Null));
        out.insert("control".into(), control.unwrap_or(Value::Null));
        out.insert("runtime".into(), coordinator.as_ref().map_or(Value::Null, |c| c.read_status()));
        out.insert("preflight".into(), coordinator.as_ref().map_or(Value::Null, |c| c.read_preflight(capabilities.as_ref())));
        out.insert("worker".into(), worker.as_ref().map_or(Value::Null, |w| w.metrics()));
        out.insert("latest_observation_sequence".into(), json!(snapshot.as_ref().map(|s| s.sequence)));
        out.insert("input_pending".into(), json!(backend.as_ref().map_or(0, |b| b.pending_requests())));
        out.insert("input_history".into(), backend.as_ref().map_or(Value::Null, |b| b.history_stats()));
        out.insert("input_delivery_read_error".into(), json!(delivery_error));
        out.insert("actions".into(), coordinator.as_ref().map_or(Value::Null, |c| c.action_stats()));
        out.insert("frames".into(), self.frame_stats());
        out.insert("trace".into(), self.journal.stats());
        out.insert("diagnostic_journal_dropped".into(), json!(journal_dropped));
        out.insert("status_write_errors".into(), json!(status_errors));
        out.insert("status_write_error".into(), json!(status_error));
        Value::Object(out)
    }

    fn publish_status(&self) -> Result<Value, String> {
        let _guard = self.status_lock.lock().unwrap_or_else(|e| e.into_inner());
        let status = self.read_status();
        write_json(&self.directory.join("status.json"), &status)?;
        Ok(status)
    }

    fn sample_status(&self) {
        while !self.sampler_stop.is_set() {
            if let Err(error) = self.publish_status() {
                let mut f = self.frames();
                f.status_errors += 1;
                f.status_error = Some(error);
            }
            self.sampler_stop.wait(Some(self.status_interval));
        }
        self.sampler_alive.store(false, Ordering::SeqCst);
    }

    /// The caller stops its runtime components first; incomplete joins stay visible.
    pub fn close(&self, shutdown: &Map<String, Value>, result: &Value, error: Option<&str>, timeout: f64) -> Result<Value, String> {
        let deadline = |seconds: f64| Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        self.sampler_stop.set();
        let sampler = self.sampler.lock().unwrap().take();
        let sampler_stopped = match sampler {
            None => true,
            Some(handle) => {
                let until = deadline(timeout);
                while self.sampler_alive.load(Ordering::SeqCst) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let stopped = !self.sampler_alive.load(Ordering::SeqCst);
                if stopped {
                    let _ = handle.join();
                }
                stopped
            }
        };
        let writer_stopped = {
            let until = deadline(timeout);
            let mut f = self.frames();
            f.closing = true;
            self.wake.notify_all();
            while !f.finished {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                f = self.writer_done.wait_timeout(f, left).unwrap_or_else(|e| e.into_inner()).0;
            }
            f.finished
        };
        if writer_stopped && let Some(handle) = self.writer.lock().unwrap().take() {
            let _ = handle.join();
        }
        let mut shutdown = shutdown.clone();
        shutdown.insert("status_sampler".into(), json!(sampler_stopped));
        shutdown.insert("frame_writer".into(), json!(writer_stopped));
        self.submit(&json!({"event": "run_shutdown", "run_id": self.journal.run_id, "shutdown": shutdown,
                            "result_summary": terminal_result_summary(result),
                            "full_result": {"file": self.report_filename, "json_pointer": "/result"},
                            "error": error.map(|e| truncate(e, 512))}));
        shutdown.insert("trace_writer".into(), json!(self.journal.close(timeout)?));
        let mut status = self.read_status();
        let falsy = |value: &Value| match value {
            Value::Null => true,
            Value::Bool(b) => !b,
            Value::Number(n) => n.as_f64() == Some(0.0),
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
        };
        let journal_dropped = self.frames().journal_dropped;
        let status_errors = self.frames().status_errors;
        let field = |section: &str, name: &str| status[section].get(name).cloned().unwrap_or(json!(0));
        let telemetry_complete = shutdown.values().all(|v| !falsy(v)) && status["trace"]["write_complete"] == json!(true)
            && status["frames"]["write_complete"] == json!(true) && journal_dropped == 0 && status_errors == 0
            && falsy(&field("worker", "diagnostic_dropped")) && falsy(&field("actions", "journal_dropped"))
            && falsy(&status["input_delivery_read_error"]) && falsy(&field("input_history", "logging_gaps"));
        let empty = Map::new();
        let data = result.as_object().unwrap_or(&empty);
        let get = |name: &str| data.get(name).cloned().unwrap_or(Value::Null);
        let error_value = error.filter(|e| !e.is_empty()).map(|e| json!(e));
        let mut reason = error_value.clone().or_else(|| Some(get("first_blocker")).filter(|v| !falsy(v)))
            .unwrap_or_else(|| get("reason"));
        let phase = if !falsy(&get("cancel_requested")) {
            "canceled"
        } else if error_value.is_some() || !telemetry_complete || get("state") == json!("blocked")
            || get("capture_published") == json!(false) || !falsy(&get("dispatcher_error")) {
            if !(error_value.is_some() || get("state") == json!("blocked")) {
                reason = json!("incomplete_diagnostic_evidence");
            }
            if telemetry_complete && get("capture_published") == json!(false) && error_value.is_none() {
                reason = json!("capture_not_verified");
            }
            "blocked"
        } else {
            "completed"
        };
        let mut warnings = Vec::new();
        if !falsy(&get("warning")) {
            warnings.push(py_str(&get("warning")));
        }
        if !falsy(&get("firing_state_after_probe")) {
            warnings.push(format!("firing_state_after_probe: {}", py_str(&get("firing_state_after_probe"))));
        }
        let reason_text = (!reason.is_null()).then(|| reason.as_str().map_or_else(|| py_str(&reason), str::to_string));
        self.update_execution(Update { phase: Some(phase.into()), reason: reason_text.clone(), terminal: true,
                                       blocker: if phase == "blocked" || phase == "canceled" { reason_text } else { None },
                                       warnings: Some(warnings), ..Update::default() });
        let execution = self.execution.read(Some(status["execution"]["last_input_intent"].clone()).filter(|v| !v.is_null()),
                                            Some(status["execution"]["last_input_delivery"].clone()).filter(|v| !v.is_null()));
        status["execution"] = execution;
        let input_requests = self.attached.lock().unwrap().backend.as_ref().map(|b| b.records()).unwrap_or_default();
        let mut report = status.as_object().unwrap().clone();
        report.insert("result".into(), result.clone());
        report.insert("error".into(), json!(error));
        report.insert("shutdown".into(), Value::Object(shutdown));
        report.insert("complete_diagnostics".into(), json!(telemetry_complete));
        report.insert("input_requests".into(), Value::Array(input_requests));
        report.insert("lifecycle".into(), json!("finalized"));
        report.insert("ended_utc".into(), json!(utc_iso()));
        let report = Value::Object(report);
        write_json(&self.directory.join(&self.report_filename), &report)?;
        write_json(&self.directory.join("status.json"), &report)?;
        Ok(report)
    }
}

/// The status file's view of one snapshot: every field with its freshness and confidence.
pub fn observation_status(manifest: &Value, snapshot: Option<&Snapshot>, now: f64) -> Value {
    let Some(snapshot) = snapshot else { return Value::Null };
    let maximum_age = manifest["configuration"].get("maximum_image_age").cloned().unwrap_or(json!(2.0));
    let maximum = maximum_age.as_f64().unwrap_or(2.0);
    let evidence = snapshot.fields.get("ocr_evidence").filter(|f| f.valid).and_then(|f| f.value.as_object()).cloned().unwrap_or_default();
    let mut fields = Map::new();
    for (name, field) in &snapshot.fields {
        let age = now - field.observed_at;
        let (value, finite) = finite_observation_value(&field.value);
        let key = if name == "target_max_hp" { "target_hp_confidence".to_string() } else { format!("{name}_confidence") };
        let confidence = if evidence.is_empty() { None } else { evidence.get(&key).and_then(|c| (c.is_number()).then(|| c.clone())) }
            .filter(|c| c.as_f64().is_some_and(f64::is_finite));
        fields.insert(name.clone(), json!({"value": if finite { value } else { Value::Null }, "valid": field.valid && finite,
            "reason": field.reason.clone().filter(|r| !r.is_empty()).or_else(|| (!finite).then(|| "nonfinite_observation_value".to_string())),
            "source_valid": field.valid, "observed_at": pyjson::float(field.observed_at), "age_seconds": pyjson::float(age),
            "fresh": 0.0 <= age && age < maximum, "observed_in_current_image": field.observed_at == snapshot.acquired_at,
            "confidence": confidence}));
    }
    json!({"sequence": snapshot.sequence, "acquisition_sequence": snapshot.acquisition_sequence,
           "acquired_at": pyjson::float(snapshot.acquired_at), "published_at": pyjson::float(snapshot.published_at),
           "age_seconds": pyjson::float(now - snapshot.acquired_at), "context": snapshot.context().plain(), "healthy": snapshot.healthy,
           "reason": snapshot.reason, "maximum_image_age_seconds": maximum_age, "fields": fields})
}

/// `diagnostic.attach(backend=backend)` for the recording backend.
impl InputRequests for crate::input::RecordingInputBackend {
    fn records(&self) -> Vec<Value> {
        crate::input::RecordingInputBackend::records(self).iter().map(|r| r.to_value()).collect()
    }
    fn pending_requests(&self) -> u64 {
        crate::input::RecordingInputBackend::pending_requests(self) as u64
    }
    fn history_stats(&self) -> Value {
        crate::input::RecordingInputBackend::history_stats(self)
    }
}

/// `diagnostic.attach_dispatcher(dispatcher)` for any input dispatcher.
pub struct DispatcherDeliveries(pub Arc<dyn crate::ship::Dispatcher>);

impl Deliveries for DispatcherDeliveries {
    fn deliveries(&self) -> Result<Vec<Value>, String> {
        Ok(self.0.deliveries().iter().map(|d| d.to_value()).collect())
    }
}

/// `diagnostic.attach(worker=worker)` for a recognition worker its run shares with the sampler.
impl<S: crate::recognition::Source + 'static> Worker for Mutex<crate::recognition::RecognitionWorker<S>> {
    fn metrics(&self) -> Value {
        self.lock().unwrap_or_else(|e| e.into_inner()).metrics()
    }
}

/// `diagnostic.journal` handed on as an input journal (to the backend and the dispatcher).
pub struct RunJournal(pub Arc<DiagnosticRun>);

impl crate::input::Journal for RunJournal {
    fn submit(&self, event: Value) -> Result<bool, String> {
        Ok(self.0.journal.submit(&event))
    }
}
