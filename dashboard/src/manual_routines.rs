//! Existing guarded probes composed as Manual building blocks, not a mission
//! (`manual_routines.py`).
//!
//! Deviations:
//! - Python's `DeliveryGatedBackend` wrapper is `RecordingInputBackend::add_delivery_gate`:
//!   the run's own contract stays, the session's `may_deliver` is required of every record but
//!   a reserved cleanup stop/release, and each delivery is reported to `on_delivery` with its
//!   requested record and outcome.
//! - `close_map` and `stop_movement` run the factory's dispatcher on its own thread and wait
//!   for both deliveries (the `Dispatcher` trait has no synchronous `dispatch`).
//! - `_result`'s shutdown keys come in first-seen order (Python's came from a set).
//! - The farms' slots are fields (`gun_slots`, `rocket_slots`, loadout's by default): Python's
//!   tests patched the loadout constants instead.
//! - A program's frame is an image or an error: a capture that yields no sample is
//!   `RuntimeError: no_frame` (Python handed the program None).
//! - Assessment HP limits for the Spectris farm must be whole numbers (`ValueError: max_hp`).

use crate::approach_probe::{ApproachProbeOptions, run_approach_probe};
use crate::diagnostics::{DiagnosticRun, Settings};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::auto_repair::RepairSetting;
use crate::diagnostics::RunJournal;
use crate::field_scan::{FieldScanOptions, FrameProvider, PassRunner, run_field_scan};
use crate::gear::run_gear_change;
use crate::loadout::{FARM_GUN_SLOTS, FARM_RANGE, FARM_ROCKET_SLOTS, MINE_LASER_SLOTS, mine_fire_from, mine_fire_on, mine_stop_at};
use crate::mining::{MiningOptions, PassRequest, PassRunner as MiningPassRunner, run_mining};
use crate::observer_ui::MiningSelection;
use crate::npc_fight::{Check, FrameFn, NpcFightOptions, run_npc_fight};
use crate::program::{DispatcherFactory as ProgramFactory, RunOptions};
use crate::ship::Frame;
use crate::fly_to::{FlyOptions, run_fly_to};
use crate::ship_change::{ShipChangeOptions, run_ship_change};
use crate::spectris_farm::{SpectrisFarmOptions, run_spectris_farm};
use crate::travel::{TravelOptions, run_travel};
use crate::ui_probe::run_ui_probe;
use crate::flying_scan::{FlyingScanOptions, run_flying_scan};
use crate::input::{ActionRecord, BackendOptions, RecordingInputBackend};
use crate::manual_assist::{Reading, RunArgs, Runner, SnapshotProvider, same_target, target_reading};
use crate::pyjson::float;
use crate::recognition::{RecognitionResult, RecognitionWorker, Recognizer, Sample, Source};
use crate::scan_probe::{ScanProbeOptions, number, run_scan_probe};
use crate::ship::DispatcherFactory;
use crate::state::{FieldValue, Snapshot, SnapshotStore};
use crate::stationary_scan::{py_eq, stationary_scan_values};
use crate::sync::Event;
use crate::throttle_probe::{ThrottleProbeOptions, run_throttle_probe};
use crate::visible_scan_probe::{BLIND_Z_AFTER, VisibleScanOptions, run_visible_scan_pass, visible_scene_recognizer};
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::collections::VecDeque;

/// The one routine whose module (mining) is not ported yet.
/// Where `bring_game_forward` may click, as fractions of the client: top middle, then out.
pub const FORWARD_SPOTS: [(f64, f64); 5] = [(0.5, 0.22), (0.38, 0.28), (0.62, 0.28), (0.3, 0.4), (0.7, 0.4)];

/// Each decision's frame, half size, as decisions/<UTC time>-<decision>.jpg, so a run's log
/// lines can be matched to what the screen showed (the user, 2026-12-16). One worker takes the
/// frames; a decision taken while it is still saving the last one is skipped, never waited on.
fn decision_frames(frame: FrameFn, directory: std::path::PathBuf) -> crate::mining::OnDecision {
    let (send, receive) = std::sync::mpsc::sync_channel::<(String, String)>(1);
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(&directory);
        for (at, kind) in receive {
            let Ok(Some(image)) = frame() else { continue };
            let half = image::imageops::resize(&image, image.width() / 2, image.height() / 2, image::imageops::FilterType::Triangle);
            let path = directory.join(format!("{at}-{kind}.jpg"));
            if let Ok(file) = std::fs::File::create(&path) {
                let mut writer = std::io::BufWriter::new(file);
                let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 75).encode_image(&half); // evidence only
            }
        }
    });
    Arc::new(move |kind: &str| {
        let at = chrono::Utc::now().format("%H-%M-%S%.3f").to_string();
        let _ = send.try_send((at, kind.to_string()));
    })
}

/// Scan Field passes leave the points the last passes clicked: stars, nebula and planetoid texture
/// stay put on screen while the ship moves on, and live 2026-12-24 at 4K one nebula lump took a
/// missed click in six passes in a row (98 of 143 clicks selected nothing). Rocks move with the ship,
/// so only the last few passes count.
/// The points the next scan_field pass leaves. Its passes Z every point they click, so they
/// leave every point clicked in this view, and forget them all once a pass sends no Z (the run
/// then turns or moves).
pub fn remember_clicks(clicked: &mut VecDeque<Vec<(i64, i64)>>, outcome: &Map<String, Value>) {
    let sent = outcome.get("visible_scan").and_then(|v| v.get("scan_inputs_sent")).and_then(Value::as_i64).unwrap_or(0);
    if sent == 0 {
        clicked.clear();
        return;
    }
    clicked.push_back(clicked_points(outcome));
}

/// Where a pass clicked, whatever came of it.
pub fn clicked_points(outcome: &Map<String, Value>) -> Vec<(i64, i64)> {
    outcome.get("visible_scan").and_then(|v| v.get("rows")).and_then(Value::as_array).into_iter().flatten()
        .filter_map(|row| Some((row.get("point")?.get(0)?.as_i64()?, row.get("point")?.get(1)?.as_i64()?))).collect()
}

fn monotonic() -> f64 {
    crate::clock::monotonic()
}

fn sleep(seconds: f64) {
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0)));
}

fn invalid(at: f64, reason: &str) -> FieldValue {
    FieldValue { value: Value::Null, observed_at: at, valid: false, reason: Some(reason.into()) }
}

/// Reject changed target/hull before an existing probe can authorize input.
///
/// A restarted capture has its own epoch. Window/layout/geometry remain pinned externally;
/// identity, portrait, HP and optional stopped range are checked on every new image, without
/// pretending the HP signature is a world identity.
pub struct PinnedRecognizer<T> {
    pub recognizer: Recognizer<T>,
    pub target: Reading,
    pub baseline_distance: Option<f64>,
    pub images: u64,
    pub for_scan: bool,
}

impl<T: Sample + 'static> PinnedRecognizer<T> {
    pub fn new(recognizer: Recognizer<T>, target: Reading, baseline_distance: Option<f64>, for_scan: bool) -> Self {
        PinnedRecognizer { recognizer, target, baseline_distance, images: 0, for_scan }
    }

    pub fn into_recognizer(mut self) -> Recognizer<T> {
        Box::new(move |sample: &T| self.recognize(sample))
    }

    pub fn recognize(&mut self, sample: &T) -> Result<RecognitionResult, String> {
        let result = (self.recognizer)(sample)?;
        let mut fields = result.fields.clone();
        let window = sample.window_id();
        let at = sample.acquired_at();
        let expected = self.target.get("context").cloned().unwrap_or(Value::Null);
        if self.for_scan {
            let mut scanner_snapshot = Snapshot::new(sample.acquisition_sequence(), sample.session_epoch(),
                sample.acquisition_sequence(), at, monotonic(), sample.layout(), result.frame_size, fields.clone());
            (scanner_snapshot.healthy, scanner_snapshot.reason) = (result.healthy, result.reason.clone());
            scanner_snapshot.window_id = window.clone();
            if let Some(scanner) = stationary_scan_values(Some(&scanner_snapshot), monotonic()) {
                for name in ["hull_current", "hull_max", "target_identity", "target_max_hp"] {
                    if let Some(value) = scanner.get(name) && !fields.get(name).is_some_and(|f| f.valid) {
                        fields.insert(name.into(), FieldValue { value: value.clone(), observed_at: at, valid: true, reason: None });
                    }
                }
            }
        }
        let frame_size = json!([result.frame_size.0, result.frame_size.1]);
        if expected["window_id"] != json!(window) || expected["layout"] != json!(sample.layout()) || expected["frame_size"] != frame_size {
            let reason = "pinned_capture_geometry_changed";
            return Ok(RecognitionResult { frame_size: result.frame_size,
                fields: fields.keys().map(|name| (name.clone(), invalid(at, reason))).collect(), healthy: false,
                reason: Some(reason.into()) });
        }
        let mut reason: Option<String> = None;
        for name in ["target_identity", "target_portrait", "target_max_hp", "hull_current", "hull_max"] {
            if !fields.get(name).is_some_and(|f| f.valid && f.observed_at == at) {
                reason = Some(format!("pinned_target_field_unknown:{name}"));
                break;
            }
        }
        if reason.is_none() {
            let value = |name: &str| fields[name].value.clone();
            let target = |name: &str| self.target.get(name).cloned().unwrap_or(Value::Null);
            let cells = |v: &Value| v.as_array().cloned().unwrap_or_default();
            let portrait = cells(&value("target_portrait"));
            let difference: f64 = portrait.iter().zip(cells(&target("target_portrait")).iter())
                .map(|(a, b)| (a.as_f64().unwrap_or(f64::NAN) - b.as_f64().unwrap_or(f64::NAN)).abs()).sum::<f64>() / 144.0;
            if !py_eq(&value("target_identity"), &target("target_identity"))
                || !py_eq(&value("target_max_hp"), &target("target_max_hp"))
                || !py_eq(&value("hull_max"), &target("hull_max"))
                || !py_eq(&value("hull_current"), &value("hull_max"))
                || portrait.len() != 144 || difference > 0.75 || difference.is_nan() {
                reason = Some("pinned_target_or_full_hull_changed".into());
            }
        }
        if reason.is_none() && self.images < 2 && let Some(baseline) = self.baseline_distance {
            let distance = fields.get("distance");
            if !distance.is_some_and(|d| d.valid && d.observed_at == at
                && number(Some(&d.value)).is_some_and(|v| (v - baseline).abs() <= 5.0)) {
                reason = Some("new_leg_stopped_range_not_continuous".into());
            }
        }
        self.images += 1;
        if let Some(reason) = reason {
            let fields: IndexMap<String, FieldValue> = fields.iter().map(|(name, field)| {
                (name.clone(), if name == "speed" { field.clone() } else { invalid(at, &reason) })
            }).collect();
            return Ok(RecognitionResult { frame_size: result.frame_size, fields, healthy: result.healthy, reason: Some(reason) });
        }
        Ok(result)
    }
}

/// `source_factory(interval)`: a fresh capture source at that interval.
pub type SourceFactory<S> = Arc<dyn Fn(f64) -> Result<S, Exception> + Send + Sync>;
pub type RecognizerFactory<T> = Arc<dyn Fn() -> Result<Recognizer<T>, Exception> + Send + Sync>;

/// `GuardedManualRoutines(...)`'s keyword arguments, with Python's defaults.
pub struct RoutinesOptions<S: Source> {
    pub source_factory: Option<SourceFactory<S>>,
    pub recognizer_factory: Option<RecognizerFactory<S::Item>>,
    pub dispatcher_factory: DispatcherFactory,
    pub profile: String,
    pub window_id: String,
    pub frame_size: (u32, u32),
    pub configuration: Value,
    pub scope: String,
    pub wheel_point: Option<Value>,
    pub flight_point_assessed: bool,
    pub sample_seconds: f64,
    pub snapshot_provider: Option<SnapshotProvider>,
    pub clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// SQLite history (stats) each finished run is loaded into.
    pub stats_db: Option<PathBuf>,
    /// Auto-fight's reward statistics folder (Python's optional `stats_directory` attribute).
    pub stats_directory: Option<PathBuf>,
    /// The farms' slots: loadout's FARM_GUN_SLOTS and FARM_ROCKET_SLOTS (Python's tests patched those).
    pub gun_slots: Vec<u8>,
    pub rocket_slots: Vec<u8>,
}

impl<S: Source> RoutinesOptions<S> {
    pub fn new(dispatcher_factory: DispatcherFactory, profile: &str, window_id: &str, frame_size: (u32, u32)) -> Self {
        RoutinesOptions { source_factory: None, recognizer_factory: None, dispatcher_factory, profile: profile.into(),
            window_id: window_id.into(), frame_size, configuration: json!({}), scope: "native".into(), wheel_point: None,
            flight_point_assessed: false, sample_seconds: 5.0, snapshot_provider: None, clock: Arc::new(monotonic), stats_db: None,
            stats_directory: None, gun_slots: FARM_GUN_SLOTS.to_vec(), rocket_slots: FARM_ROCKET_SLOTS.to_vec() }
    }
}

pub struct GuardedManualRoutines<S: Source> {
    pub source_factory: Option<SourceFactory<S>>,
    pub recognizer_factory: Option<RecognizerFactory<S::Item>>,
    pub dispatcher_factory: DispatcherFactory,
    pub profile: String,
    pub window_id: String,
    pub frame_size: (u32, u32),
    pub configuration: Value,
    pub scope: String,
    pub wheel_point: Option<Value>,
    pub flight_point_assessed: bool,
    pub sample_seconds: f64,
    pub snapshot_provider: Option<SnapshotProvider>,
    pub clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub stats_db: Option<PathBuf>,
    pub stats_directory: Option<PathBuf>,
    pub gun_slots: Vec<u8>,
    pub rocket_slots: Vec<u8>,
    refocused_at: Arc<Mutex<f64>>,
}

fn drained_shutdown() -> Value {
    json!({"input_idle": true, "dispatcher": true, "recognition": true, "source": true})
}

/// A whole number from the assessment, as Python's farm took it.
fn whole(value: &Value, name: &str) -> Result<i64, Exception> {
    value.as_i64().or_else(|| value.as_f64().filter(|v| v.fract() == 0.0).map(|v| v as i64))
        .ok_or_else(|| Exception::value(name))
}

fn type_error_none() -> Exception {
    Exception::new("TypeError", "'NoneType' object is not subscriptable")
}

/// Whether the game window (window_id "pid:hwnd") is the foreground window; when it is not,
/// bring it back (at most every 2 s) and say whether that worked. The user: "the app should
/// be bringing focus on when it is lost" (live, Auto-fight ended on a lost focus).
pub fn game_in_front(window_id: &str, refocused_at: &Mutex<f64>) -> bool {
    let Some(hwnd) = window_id.split(':').nth(1).and_then(|h| h.parse::<isize>().ok()) else { return false };
    if desktop::foreground() == Some(hwnd) {
        return true;
    }
    let now = monotonic();
    {
        let mut last = refocused_at.lock().unwrap_or_else(|e| e.into_inner());
        if now - *last < 2.0 {
            return false;
        }
        *last = now;
    }
    // A synthetic Alt tap lets a background process take the foreground (as `wingman focus`).
    desktop::take_foreground(hwnd);
    sleep(0.3);
    desktop::foreground() == Some(hwnd)
}

/// The first of FORWARD_SPOTS on the client of `hwnd` whose window under it has `hwnd` as its
/// root (the game itself, not a popup or another app), and that screen point.
pub fn forward_spot(hwnd: isize) -> Option<((f64, f64), (i32, i32))> {
    let ((left, top), (width, height)) = desktop::client(hwnd)?;
    FORWARD_SPOTS.iter().map(|&(fx, fy)| ((fx, fy), (left + (width as f64 * fx) as i32, top + (height as f64 * fy) as i32)))
        .find(|&(_, point)| desktop::root_at(point) == Some(hwnd))
}

/// Click the game itself (forward_spot) to bring it in front, in physical pixels whatever the
/// process's DPI awareness; whether it then is, or None when nothing of it can be clicked.
pub fn click_forward(hwnd: isize) -> Option<bool> {
    let ((fx, fy), in_front) = desktop::physical(|| {
        let (spot, point) = forward_spot(hwnd)?;
        desktop::click(point);
        Some((spot, desktop::foreground() == Some(hwnd)))
    })?;
    crate::event_log::emit("routine", "game_clicked_forward", None, json!({"spot": [float(fx), float(fy)], "in_front": in_front}));
    Some(in_front)
}

#[cfg(windows)]
mod desktop {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSE_EVENT_FLAGS, mouse_event};
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, SetCursorPos, WindowFromPoint};

    fn handle(hwnd: isize) -> HWND {
        HWND(hwnd as *mut core::ffi::c_void)
    }

    /// Run `body` in physical pixels: the CLI measures a scaled desktop otherwise.
    pub fn physical<T>(body: impl FnOnce() -> Option<T>) -> Option<T> {
        crate::native_capture::Win32.dpi_context(|| Ok(body())).ok().flatten()
    }

    /// The client's screen origin and size.
    pub fn client(hwnd: isize) -> Option<((i32, i32), (i32, i32))> {
        let (mut rect, mut origin) = (RECT::default(), POINT { x: 0, y: 0 });
        // SAFETY: reads the geometry of the pinned window into locals.
        let ok = unsafe { GetClientRect(handle(hwnd), &mut rect).is_ok() && ClientToScreen(handle(hwnd), &mut origin).as_bool() };
        ok.then_some(((origin.x, origin.y), (rect.right, rect.bottom)))
    }

    /// The root window under a screen point.
    pub fn root_at(point: (i32, i32)) -> Option<isize> {
        // SAFETY: window queries at a point; no state changes.
        let root = unsafe { GetAncestor(WindowFromPoint(POINT { x: point.0, y: point.1 }), GA_ROOT) };
        (!root.is_invalid()).then_some(root.0 as isize)
    }

    /// A left click at a screen point, timed as Python's.
    pub fn click(point: (i32, i32)) {
        // SAFETY: moves the cursor and clicks where the caller checked the game window is.
        unsafe {
            let _ = SetCursorPos(point.0, point.1);
            std::thread::sleep(std::time::Duration::from_millis(100));
            mouse_event(MOUSE_EVENT_FLAGS(0x2), 0, 0, 0, 0);
            std::thread::sleep(std::time::Duration::from_millis(50));
            mouse_event(MOUSE_EVENT_FLAGS(0x4), 0, 0, 0, 0);
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, keybd_event};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};

    pub fn foreground() -> Option<isize> {
        // SAFETY: a foreground-window query with no arguments.
        Some(unsafe { GetForegroundWindow() }.0 as isize)
    }

    pub fn take_foreground(hwnd: isize) {
        // SAFETY: an Alt tap and a foreground request for the pinned game window.
        unsafe {
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), 0);
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(2), 0);
            let _ = SetForegroundWindow(HWND(hwnd as *mut core::ffi::c_void));
        }
    }
}

#[cfg(not(windows))]
mod desktop {
    pub fn foreground() -> Option<isize> {
        None
    }

    pub fn take_foreground(_hwnd: isize) {}

    pub fn physical<T>(body: impl FnOnce() -> Option<T>) -> Option<T> {
        body()
    }

    pub fn client(_hwnd: isize) -> Option<((i32, i32), (i32, i32))> {
        None
    }

    pub fn root_at(_point: (i32, i32)) -> Option<isize> {
        None
    }

    pub fn click(_point: (i32, i32)) {}
}

impl<S: Source + 'static> GuardedManualRoutines<S> {
    pub fn new(options: RoutinesOptions<S>) -> Result<Self, Exception> {
        let o = options;
        if (o.scope != "native" && o.scope != "synthetic") || o.sample_seconds != 5.0 {
            return Err(Exception::value("guarded_manual_approach_requires_five_second_checks"));
        }
        Ok(GuardedManualRoutines { source_factory: o.source_factory, recognizer_factory: o.recognizer_factory,
            dispatcher_factory: o.dispatcher_factory, profile: o.profile, window_id: o.window_id, frame_size: o.frame_size,
            configuration: o.configuration, scope: o.scope, wheel_point: o.wheel_point, flight_point_assessed: o.flight_point_assessed,
            sample_seconds: o.sample_seconds, snapshot_provider: o.snapshot_provider, clock: o.clock, stats_db: o.stats_db,
            stats_directory: o.stats_directory, gun_slots: o.gun_slots, rocket_slots: o.rocket_slots,
            refocused_at: Arc::new(Mutex::new(f64::NEG_INFINITY)) })
    }

    /// 2560 x 1440 or a larger 16:9 client (full-screen 4K), read at its HUD scale.
    pub fn supports_visible_scan(&self) -> bool {
        let (width, height) = self.frame_size;
        width >= 2560 && width * 9 == height * 16
    }

    fn source_factory(&self) -> Result<SourceFactory<S>, Exception> {
        self.source_factory.clone().ok_or_else(|| Exception::new("TypeError", "'NoneType' object is not callable"))
    }

    fn recognizer_factory(&self) -> Result<RecognizerFactory<S::Item>, Exception> {
        self.recognizer_factory.clone().ok_or_else(|| Exception::new("TypeError", "'NoneType' object is not callable"))
    }

    fn observe(&self) -> SnapshotProvider {
        self.snapshot_provider.clone().unwrap_or_else(|| Arc::new(|| Err(Exception::new("TypeError", "'NoneType' object is not callable"))))
    }

    /// The factory with the session gate: `may_deliver()` (or `also()`) for every record but
    /// a reserved cleanup stop/release, each delivery reported to `on_delivery`.
    pub fn gated(&self, args: &RunArgs, also: Vec<Arc<AtomicBool>>) -> DispatcherFactory {
        let (inner, may_deliver, on_delivery) = (self.dispatcher_factory.clone(), args.may_deliver.clone(), args.on_delivery.clone());
        Arc::new(move |backend: Arc<RecordingInputBackend>, journal| {
            let (may_deliver, also, on_delivery) = (may_deliver.clone(), also.clone(), on_delivery.clone());
            // Reserved stop/release cleanup must remain possible after cancellation.
            backend.add_delivery_gate(Arc::new(move |record: &ActionRecord| {
                record.is_cleanup() || may_deliver() || also.iter().any(|on| on.load(Ordering::SeqCst))
            }), Arc::new(move |record: &ActionRecord, outcome: &str| on_delivery(record, outcome)));
            inner(backend, journal)
        })
    }

    /// stop.json in the run folder: manual or auto, who stopped it and the concrete cause
    /// (event_log.classify), for the history's runs (stats).
    fn record_stop(output: &Path, cancel_file: &Path, result: Option<&Value>, error: Option<&str>) {
        let text = std::fs::read_to_string(cancel_file).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let reason = error.map(str::to_string).or_else(|| result.and_then(|r| r.get("reason")).and_then(Value::as_str).map(str::to_string));
        let (stop, cause) = crate::event_log::classify(text.as_deref(), reason.as_deref());
        if std::fs::create_dir_all(output).is_ok()
            && let Ok(body) = crate::pyjson::dumps(&json!({"stop": stop, "stopped_by": text, "cause": cause, "reason": reason}),
                                                     crate::pyjson::DEFAULT) {
            let _ = std::fs::write(output.join("stop.json"), body); // a reading only: never fails a run
        }
    }

    /// One fresh capture (headings, scanned rocks); a pass's own source is closed by now. A
    /// game window that is covered or not in front is waited out, brought back to the front,
    /// for up to `cover_wait` s: live (2026-11-29) Auto-fight ended four times in 25 min on a
    /// Windows notification toast over a corner, or a lost focus.
    fn frame_fn(&self, cancel_file: &Path, cover_wait: f64) -> FrameFn {
        let (factory, cancel_file, native) = (self.source_factory.clone(), cancel_file.to_path_buf(), self.scope == "native");
        let (window_id, refocused_at) = (self.window_id.clone(), self.refocused_at.clone());
        Arc::new(move || -> Result<Option<RgbImage>, Exception> {
            let until = monotonic() + cover_wait;
            loop {
                let factory = factory.as_ref().ok_or_else(|| Exception::new("TypeError", "'NoneType' object is not callable"))?;
                let mut source = factory(0.5)?;
                let sample = source.next_sample(&Event::new());
                let _ = source.close();
                match sample {
                    Ok(sample) => return sample.map(|s| s.image().map_err(Exception::runtime)).transpose(),
                    Err(exc) => {
                        let covered = exc.contains("occluded") || exc.contains("not foreground");
                        if !covered || monotonic() >= until || cancel_file.exists() {
                            return Err(Exception::new("NativeCaptureError", exc));
                        }
                        crate::event_log::emit("routine", "game_window_covered", None, json!({"reason": exc}));
                    }
                }
                if native {
                    game_in_front(&window_id, &refocused_at);
                }
                sleep(1.0);
            }
        })
    }

    /// `frame` as a program's ship takes it: an image or an error.
    fn ship_frame(&self, cancel_file: &Path) -> Frame {
        let frame = self.frame_fn(cancel_file, 120.0);
        Arc::new(move || frame()?.ok_or_else(|| Exception::runtime("no_frame")))
    }

    fn focused(&self) -> Option<Check> {
        (self.scope == "native").then(|| {
            let (window_id, refocused_at) = (self.window_id.clone(), self.refocused_at.clone());
            Arc::new(move || game_in_front(&window_id, &refocused_at)) as Check
        })
    }

    /// A program's run options around the gated factory (its journal is the run's diagnostics).
    fn program_options(&self, factory: DispatcherFactory, args: &RunArgs) -> RunOptions {
        let program_factory: ProgramFactory = Box::new(move |backend, diagnostic| factory(backend, Some(Arc::new(RunJournal(diagnostic)))));
        let observe = self.observe();
        let mut options = RunOptions::new(program_factory, Arc::new(move || observe()), self.ship_frame(&args.cancel_file), &self.profile,
                                          (self.frame_size.0 as i64, self.frame_size.1 as i64), &args.cancel_file);
        options.configuration = self.configuration.as_object().cloned().unwrap_or_default();
        options.scope = self.scope.clone();
        options.focused = self.focused();
        options
    }

    fn visible_options(&self, name: &str, args: &RunArgs) -> VisibleScanOptions {
        let mut options = VisibleScanOptions::new(&self.profile, &self.window_id, self.frame_size,
                                                  args.expected_target.clone().map(Value::Object));
        options.configuration = self.configuration.clone();
        options.scope = self.scope.clone();
        options.safe_scene_assessed = name == "auto_mine" || args.assessment.get("safe_stopped_scene") == Some(&json!(true));
        options.cancel_file = Some(args.cancel_file.clone());
        options
    }

    fn run_named(&self, name: &str, args: &RunArgs) -> Result<Value, Exception> {
        let output = args.output.clone();
        let dispatcher = self.gated(args, Vec::new());
        if name == "scan_flying" {
            (args.on_progress)(&output);
            let target = args.expected_target.clone().ok_or_else(|| Exception::new("AttributeError", "'NoneType' object has no attribute 'get'"))?;
            let mut options = FlyingScanOptions::new(self.observe(), target, &self.profile, self.frame_size, &args.cancel_file);
            (options.configuration, options.scope) = (self.configuration.clone(), self.scope.clone());
            let mut result = run_flying_scan(&output, &dispatcher, options)?;
            result.insert("manual_assist".into(), json!(true));
            result.insert("routine".into(), json!(name));
            return Ok(Value::Object(result));
        }
        // The auto-repair switch sits beside the runs (as the mining resources): read on every check.
        let parent = output.parent().map(Path::to_path_buf).unwrap_or_default();
        let repair = Arc::new(RepairSetting::new(parent.join(crate::auto_repair::SETTING_FILE)));
        let restock = Arc::new(RepairSetting::new(parent.join(crate::ammo_restock::SETTING_FILE)));
        let repair_enabled: Check = Arc::new(move || repair.get());
        let restock_enabled: Check = Arc::new(move || restock.get());
        let key = |name: &str| args.assessment.get(name).cloned().ok_or_else(|| Exception::new("KeyError", format!("'{name}'")));
        if name == "npc_fight" {
            let fight = output.join("npc_fight");
            (args.on_progress)(&fight);
            let guns = Arc::new(AtomicBool::new(false));
            // Stop/pause still let the presses that turn weapons back off through.
            let factory = self.gated(args, vec![guns.clone()]);
            let program_factory: ProgramFactory = Box::new(move |backend, diagnostic| factory(backend, Some(Arc::new(RunJournal(diagnostic)))));
            let observe = self.observe();
            let mut options = NpcFightOptions::new(program_factory, self.configuration.as_object().cloned().unwrap_or_default(),
                &self.profile, self.frame_size, &args.cancel_file, Some(Arc::new(move || observe())));
            options.scope = self.scope.clone();
            options.guns_state = Some(guns);
            options.repair_enabled = repair_enabled;
            options.frame = Some(self.frame_fn(&args.cancel_file, 120.0));
            (options.gun_slots, options.rocket_slots) = (self.gun_slots.clone(), self.rocket_slots.clone());
            options.max_range = serde_json::Number::from_f64(FARM_RANGE).expect("finite");
            options.stats_directory = self.stats_directory.clone();
            options.focused = self.focused();
            return run_npc_fight(&fight, options).map(Value::Object);
        }
        if name == "spectris_farm" {
            (args.on_progress)(&output.join("spectris_farm"));
            let targets = args.assessment.get("targets").cloned().unwrap_or(Value::Null);
            let has = |what: &str| match &targets {
                Value::Array(items) => items.iter().any(|item| item.as_str() == Some(what)),
                Value::String(text) => text.contains(what),
                _ => false,
            };
            let mut farm = SpectrisFarmOptions { platforms: has("Platforms"), drones: has("Drones"),
                exrun_drones: args.assessment.get("exrun_drones") == Some(&json!(true)),
                prey: args.assessment.get("prey").and_then(Value::as_str).unwrap_or("yellow").into(),
                gun_slots: self.gun_slots.clone(), rocket_slots: self.rocket_slots.clone(), repair_enabled,
                restock_enabled, rocket_range: FARM_RANGE, ..SpectrisFarmOptions::default() };
            if crate::manual_assist::truthy(args.assessment.get("max_hp")) {
                farm.drone_max_hp = whole(&args.assessment["max_hp"], "max_hp")?;
            }
            if let Some(slots) = args.assessment.get("farm_set_slots").and_then(Value::as_array) {
                farm.farm_set_slots = slots.iter().filter_map(Value::as_u64).map(|n| n as u8).collect();
            }
            if args.assessment.get("one_at_a_time") == Some(&json!(true)) {
                farm.drone_rockets = vec![]; // every rocket stays on a target until it is down
            }
            if crate::manual_assist::truthy(args.assessment.get("platform_hp")) {
                farm.platform_hp = whole(&args.assessment["platform_hp"], "platform_hp")?;
            }
            return run_spectris_farm(&output, farm, self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "ship_change" {
            (args.on_progress)(&output.join("ship_change"));
            let ship = key("ship")?;
            let undock = args.assessment.get("undock").is_none_or(|v| crate::manual_assist::truthy(Some(v)));
            let change = ShipChangeOptions { undock, ..ShipChangeOptions::default() };
            return run_ship_change(&output, ship.as_str(), change, self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "gear_change" {
            (args.on_progress)(&output.join("gear_change"));
            let (ship, ops) = (key("ship")?, key("ops")?);
            return run_gear_change(&output, &ship, &ops, None, self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "ui_probe" {
            (args.on_progress)(&output.join("ui_probe"));
            let steps = key("steps")?;
            return run_ui_probe(&output, &steps, None, self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "travel" {
            (args.on_progress)(&output.join("travel"));
            let sector = key("sector")?;
            return run_travel(&output, sector.as_str(), TravelOptions::default(), self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "fly_to" {
            (args.on_progress)(&output.join("fly_to"));
            let spot = key("spot")?;
            return run_fly_to(&output, spot.as_str().unwrap_or_default(), FlyOptions::default(), self.program_options(dispatcher, args)).map(Value::Object);
        }
        if name == "auto_mine" {
            (args.on_progress)(&output.join("mining"));
            let (guns, moving) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            // Stop/pause still let G off and the PageDown that ends an approach through.
            let gated = self.gated(args, vec![guns.clone(), moving.clone()]);
            let mining_dispatcher: ProgramFactory = Box::new(move |backend, diagnostic| gated(backend, Some(Arc::new(RunJournal(diagnostic)))));
            // The panel's toggles, in memory.
            let selection = MiningSelection::at(&output.parent().unwrap_or(Path::new("")).join("mining-resources.json"));
            let resources: Vec<String> = args.assessment.get("resources").and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
            // Looked up when a pass runs, as Python's scan_view does.
            let (source_factory, recognizer_factory) = (self.source_factory.clone(), self.recognizer_factory.clone());
            let (pass_dispatcher, template) = (dispatcher.clone(), self.visible_options(name, args));
            let pass_runner: MiningPassRunner = Box::new(move |request: PassRequest| {
                // Frames every .2 s: the pass waits on the game, not on its own captures.
                let mut options = VisibleScanOptions::new(&template.profile, &template.expected_window_id, template.frame_size,
                                                          template.expected_scene.clone());
                (options.configuration, options.scope, options.safe_scene_assessed, options.cancel_file) =
                    (template.configuration.clone(), template.scope.clone(), template.safe_scene_assessed, template.cancel_file.clone());
                options.colour_within = Some(request.colour_within);
                options.scan_within = Some(request.scan_within);
                options.skip = request.skip.iter().filter_map(|point| Some((point.get(0)?.as_i64()?, point.get(1)?.as_i64()?))).collect();
                let stop_when = request.stop_when;
                options.stop_when = Some(Box::new(move |row: &Map<String, Value>| stop_when(&Value::Object(row.clone()))));
                let on_image = request.on_image;
                options.on_image = Some(Arc::new(move |image: &RgbImage, taken: f64| on_image(Some(image), taken)));
                let not_callable = || Exception::new("TypeError", "'NoneType' object is not callable");
                let sources = source_factory.clone().ok_or_else(not_callable)?;
                let recognizers = recognizer_factory.clone().ok_or_else(not_callable)?;
                run_visible_scan_pass(&request.directory, move || sources(0.2), move || recognizers(), &pass_dispatcher,
                                      visible_scene_recognizer(), options).map(Value::Object)
            });
            let frame = self.frame_fn(&args.cancel_file, 120.0);
            let configuration = self.configuration.as_object().cloned().unwrap_or_default();
            let mut options = MiningOptions::new(resources, mining_dispatcher, self.observe(), Some(frame), pass_runner,
                                                 configuration, &self.profile, self.frame_size, &args.cancel_file);
            options.resources_now = Some(Arc::new(move || Ok(Some(selection.get()))));
            (options.scope, options.weapons_state, options.moving_state) = (self.scope.clone(), Some(guns), Some(moving));
            (options.fire_from, options.fire_on, options.stop_at) = (mine_fire_from(), mine_fire_on(), mine_stop_at());
            options.laser_slots = MINE_LASER_SLOTS.to_vec();
            options.survey = args.assessment.get("survey").and_then(Value::as_i64).unwrap_or(0);
            options.in_place = args.assessment.get("in_place") == Some(&Value::Bool(true));
            // Brake at the optimal range: at 15 m/s the ship coasts ~45 m and settles about 800 m
            // out (at 1 km it settled at 985 m, live 2026-12-16).
            (options.brake_at, options.cruise_speed) = (Some(mine_fire_from()), Some(15.0));
            options.focused = self.focused();
            options.on_decision = Some(decision_frames(self.frame_fn(&args.cancel_file, 0.0), output.join("decisions")));
            return run_mining(&output, options).map(Value::Object);
        }
        if name == "scan_field" {
            (args.on_progress)(&output.join("moves"));
            let moving = Arc::new(AtomicBool::new(false));
            // Stop/pause still let the PageDown that ends a move through.
            let move_dispatcher = self.gated(args, vec![moving.clone()]);
            let (source_factory, recognizer_factory) = (self.source_factory()?, self.recognizer_factory()?);
            let (pass_dispatcher, pass_options) = (dispatcher.clone(), self.visible_options(name, args));
            let options_template = Arc::new(Mutex::new(pass_options));
            let mut clicked: VecDeque<Vec<(i64, i64)>> = VecDeque::new();
            let pass_runner: PassRunner = Box::new(move |path: &Path| {
                // Frames every .2 s: the pass waits on the game, not on its own captures.
                let template = options_template.lock().unwrap();
                let mut options = VisibleScanOptions::new(&template.profile, &template.expected_window_id, template.frame_size,
                                                          template.expected_scene.clone());
                (options.configuration, options.scope, options.safe_scene_assessed, options.cancel_file) =
                    (template.configuration.clone(), template.scope.clone(), template.safe_scene_assessed, template.cancel_file.clone());
                drop(template);
                options.skip = clicked.iter().flatten().copied().collect();
                // Z after every click, unverified: live 2026-12-25 on one reset Gemino field this
                // counted 18 scans in 85 s where verified passes counted 15 in 134 s.
                options.blind_z_after = Some(BLIND_Z_AFTER);
                let (sources, recognizers) = (source_factory.clone(), recognizer_factory.clone());
                let outcome = run_visible_scan_pass(path, move || sources(0.2), move || recognizers(), &pass_dispatcher,
                                                    visible_scene_recognizer(), options)?;
                remember_clicks(&mut clicked, &outcome);
                Ok(outcome)
            });
            let mut options = FieldScanOptions::new(self.observe(), &self.profile, self.frame_size, &args.cancel_file);
            (options.configuration, options.scope, options.moving_state) = (self.configuration.clone(), self.scope.clone(), Some(moving));
            let frame = self.frame_fn(&args.cancel_file, 120.0);
            options.frame = Some(Box::new(move || frame()) as FrameProvider);
            options.focused = self.focused().map(|check| Box::new(move || check()) as Box<dyn Fn() -> bool>);
            return run_field_scan(&output, pass_runner, &move_dispatcher, options).map(Value::Object);
        }
        if name == "scan_nearby_unscanned" {
            (args.on_progress)(&output);
            let (sources, recognizers) = (self.source_factory()?, self.recognizer_factory()?);
            let mut options = self.visible_options(name, args);
            options.safe_scene_assessed = args.assessment.get("safe_stopped_scene") == Some(&json!(true));
            return run_visible_scan_pass(&output, move || sources(0.5), move || recognizers(), &dispatcher,
                                         visible_scene_recognizer(), options).map(Value::Object);
        }
        let with_suffix = |suffix: &str| {
            let base = output.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            output.with_file_name(format!("{base}{suffix}"))
        };
        if name == "scan_selected" {
            let target = args.expected_target.clone().ok_or_else(type_error_none)?;
            let path = with_suffix("-scan");
            let (sources, recognizers, configuration) = self.common(name, args, &path, &target)?;
            let baseline = number(target.get("distance"));
            let mut options = ScanProbeOptions::new(configuration, &self.profile, &self.window_id, self.frame_size,
                                                    args.assessment.get("safe_stopped_scene") == Some(&json!(true)));
            (options.scope, options.cancel_file) = (self.scope.clone(), Some(args.cancel_file.clone()));
            let mut result = run_scan_probe(&path, move || sources(0.5),
                move || Ok(PinnedRecognizer::new(recognizers()?, target, baseline, true).into_recognizer()), &dispatcher, options)?;
            result.insert("manual_assist".into(), json!(true));
            result.insert("routine".into(), json!(name));
            return Ok(Value::Object(result));
        }
        if name != "approach_current_target" {
            return Ok(json!({"state": "blocked", "reason": "nearby_target_discovery_not_available", "shutdown": drained_shutdown()}));
        }
        let target = args.expected_target.clone().ok_or_else(type_error_none)?;
        let distance = number(target.get("distance")).unwrap_or(f64::NAN);
        if distance <= 800.0 {
            let path = with_suffix("-stopped-verification");
            (args.on_progress)(&path);
            return self.verify_already_stopped(&path, &args.cancel_file, &target, &args.may_deliver).map(Value::Object);
        }
        let wheel_point = self.wheel_point.as_ref().and_then(Value::as_array).filter(|p| p.len() == 2)
            .and_then(|p| Some((p[0].as_i64().filter(|_| p[0].is_i64() || p[0].is_u64())?, p[1].as_i64().filter(|_| p[1].is_i64() || p[1].is_u64())?)))
            .filter(|&(x, y)| 0 <= x && x < self.frame_size.0 as i64 && 0 <= y && y < self.frame_size.1 as i64);
        let assessed = |key: &str| args.assessment.get(key) == Some(&json!(true));
        let Some(wheel_point) = wheel_point.filter(|_| assessed("flight_point")) else {
            return Ok(json!({"state": "blocked", "reason": "assessed_reduced_speed_wheel_point_required", "shutdown": drained_shutdown()}));
        };
        let mut legs: Vec<Value> = Vec::new();
        let mut stopped_distance = target.get("distance").cloned().unwrap_or(Value::Null);
        if distance >= 1550.0 {
            let path = with_suffix("-cruise");
            let (sources, recognizers, configuration) = self.common(name, args, &path, &target)?;
            let mut options = ApproachProbeOptions::new(configuration, &self.profile, &self.window_id, self.frame_size);
            (options.clear_corridor_assessed, options.aligned_heading_assessed, options.safe_stopped_scene_assessed) =
                (assessed("clear_corridor"), assessed("aligned_heading"), assessed("safe_stopped_scene"));
            (options.scope, options.cancel_file) = (self.scope.clone(), Some(args.cancel_file.clone()));
            (options.brake_at, options.max_thrust_seconds, options.sample_interval, options.decision_interval) = (1300.0, None, 5.0, 5.0);
            (options.baseline_seconds, options.stop_seconds) = (12.0, 35.0);
            let pinned = target.clone();
            let cruise = run_approach_probe(&path, move || sources(5.0),
                move || Ok(PinnedRecognizer::new(recognizers()?, pinned, Some(distance), false).into_recognizer()), &dispatcher, options)?;
            let (state, reason, stopped) = (cruise["state"].clone(), cruise["reason"].clone(), crate::manual_assist::truthy(cruise.get("final_stop_observed")));
            stopped_distance = cruise.get("final_stop_distance").cloned().unwrap_or(Value::Null);
            legs.push(Value::Object(cruise));
            if state != json!("proved") || !stopped {
                return Ok(Self::result(&legs, &json!("blocked"), &reason));
            }
            // Do not carry target identity across a new capture merely because a previous
            // probe returned success. Its next baseline is range-pinned too; cancellation
            // blocks the next leg before any input.
            if !(args.may_deliver)() || args.cancel_file.exists() {
                return Ok(Self::result(&legs, &json!("blocked"), &json!("canceled_between_approach_legs")));
            }
        }
        let stopped = number(Some(&stopped_distance)).unwrap_or(f64::NAN);
        if stopped <= 800.0 {
            return Ok(Self::result(&legs, &json!("recorded"), &json!("already_in_range_after_cruise")));
        }
        let path = with_suffix("-slow");
        let (sources, recognizers, configuration) = self.common(name, args, &path, &target)?;
        let mut options = ThrottleProbeOptions::new(configuration, &self.profile, &self.window_id, self.frame_size, wheel_point, 1);
        (options.clear_corridor_assessed, options.aligned_heading_assessed, options.safe_stopped_scene_assessed,
         options.flight_point_assessed) = (assessed("clear_corridor"), assessed("aligned_heading"), assessed("safe_stopped_scene"),
                                           assessed("flight_point"));
        (options.scope, options.cancel_file, options.sample_interval, options.baseline_seconds, options.stop_seconds, options.brake_at) =
            (self.scope.clone(), Some(args.cancel_file.clone()), 5.0, 12.0, 35.0, Some(800.0));
        let slow = run_throttle_probe(&path, move || sources(5.0),
            move || Ok(PinnedRecognizer::new(recognizers()?, target, Some(stopped), false).into_recognizer()), &dispatcher, options)?;
        let (state, reason) = (slow["state"].clone(), slow["reason"].clone());
        legs.push(Value::Object(slow));
        Ok(Self::result(&legs, &state, &reason))
    }

    /// The shared probe seams: progress, the capture factories and the pinned configuration.
    #[allow(clippy::type_complexity)]
    fn common(&self, _name: &str, args: &RunArgs, directory: &Path, target: &Reading)
        -> Result<(SourceFactory<S>, RecognizerFactory<S::Item>, Value), Exception> {
        (args.on_progress)(directory);
        let mut configuration = self.configuration.as_object().cloned().unwrap_or_default();
        configuration.insert("manual_assist".into(), json!(true));
        let mut pin = Map::new();
        for key in ["context", "sequence", "acquired_at", "target_identity", "target_max_hp"] {
            pin.insert(key.into(), target.get(key).cloned().ok_or_else(|| Exception::new("KeyError", format!("'{key}'")))?);
        }
        configuration.insert("selected_target_pin".into(), Value::Object(pin));
        configuration.insert("supervisor_assessment".into(), args.assessment.clone());
        Ok((self.source_factory()?, self.recognizer_factory()?, Value::Object(configuration)))
    }

    /// The legs' outcome as one result.
    pub fn result(legs: &[Value], state: &Value, reason: &Value) -> Value {
        let mut names: Vec<String> = Vec::new();
        for leg in legs {
            for name in leg.get("shutdown").and_then(Value::as_object).into_iter().flat_map(|s| s.keys()) {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        let shutdown: Map<String, Value> = names.iter().map(|name| (name.clone(), json!(legs.iter()
            .filter_map(|leg| leg.get("shutdown").and_then(|s| s.get(name))).all(|v| v == &json!(true))))).collect();
        let last = legs.last();
        json!({"state": state, "reason": reason, "legs": legs, "shutdown": shutdown,
               "complete_diagnostics": legs.iter().all(|leg| leg.get("complete_diagnostics") == Some(&json!(true))),
               "final_stop_observed": last.map_or(json!(false), |l| l.get("final_stop_observed").cloned().unwrap_or(json!(false))),
               "final_stop_distance": last.and_then(|l| l.get("final_stop_distance").cloned()).unwrap_or(Value::Null),
               "mining_ready": false, "native_composed_approach_acceptance": "pending"})
    }

    /// Two newly acquired, consistent zero images; no input object exists.
    fn verify_already_stopped(&self, path: &Path, cancel_file: &Path, target: &Reading, may_deliver: &Arc<dyn Fn() -> bool + Send + Sync>)
        -> Result<Map<String, Value>, Exception> {
        let mut configuration = self.configuration.as_object().cloned().unwrap_or_default();
        for (k, v) in [("maximum_image_age", json!(2.0)), ("input_disabled", json!(true)), ("manual_assist", json!(true))] {
            configuration.insert(k.into(), v);
        }
        let diagnostic = DiagnosticRun::new(path, &format!("{}_manual_stopped_verification", self.scope), &Value::Object(configuration),
            Settings { max_frames: Some(8), ..Settings::default() }).map_err(Exception::runtime)?;
        let store = Arc::new(SnapshotStore::new(256).expect("capacity"));
        let mut source: Option<Arc<Mutex<S>>> = None;
        let mut worker: Option<Arc<Mutex<RecognitionWorker<Arc<Mutex<S>>>>>> = None;
        let mut rows: Vec<Value> = Vec::new();
        let mut reason = "stopped_verification_timeout".to_string();
        let mut error: Option<String> = None;
        let mut shutdown = Map::new();
        shutdown.insert("input_idle".into(), json!(true));
        shutdown.insert("dispatcher".into(), json!(true));
        let distance = number(target.get("distance")).unwrap_or(f64::NAN);
        let body = (|| -> Result<(), Exception> {
            let opened = Arc::new(Mutex::new(self.source_factory()?(0.5)?));
            source = Some(opened.clone());
            let pinned = PinnedRecognizer::new(self.recognizer_factory()?()?, target.clone(), Some(distance), false);
            let running = Arc::new(Mutex::new(RecognitionWorker::new(opened, pinned.into_recognizer(), store.clone(), None,
                                                                     Some(diagnostic.clone()))));
            worker = Some(running.clone());
            diagnostic.attach(Some(running.clone()), Some(store.clone()), None, None, None).map_err(Exception::runtime)?;
            diagnostic.update_execution(Update { phase: Some("baseline".into()),
                processing: Some("verifying two fresh stopped images".into()),
                waiting_for: Some("unchanged selected target, full hull and zero speed".into()),
                expected_next_step: Some("report already in range without requesting any input".into()), ..Update::default() });
            running.lock().unwrap().start().map_err(Exception::runtime)?;
            let (deadline, mut sequence, mut first): (f64, u64, Option<Reading>) = ((self.clock)() + 3.0, 0, None);
            while (self.clock)() < deadline {
                if !may_deliver() || cancel_file.exists() {
                    reason = "canceled_before_stopped_verification".into();
                    break;
                }
                if let Some(snapshot) = store.wait_for_sequence(sequence, 0.05).map_err(|e| Exception::value(e.0))? {
                    sequence = snapshot.sequence;
                    let reading = match target_reading(Some(&snapshot), (self.clock)(), true, true, false) {
                        Ok(reading) => reading,
                        Err(invalid) => {
                            reason = invalid;
                            break;
                        }
                    };
                    let now_distance = number(reading.get("distance")).unwrap_or(f64::NAN);
                    if now_distance > 800.0 || (now_distance - distance).abs() > 5.0 || now_distance.is_nan() {
                        reason = "stopped_range_not_continuous_or_outside_800".into();
                        break;
                    }
                    // Capture epoch is new, but two verification images must share their own
                    // context and increasing acquisition times.
                    if let Some(first) = &first && (!same_target(Some(first), Some(&reading))
                        || number(reading.get("acquired_at")) <= number(first.get("acquired_at"))) {
                        reason = "stopped_images_not_consistent".into();
                        break;
                    }
                    rows.push(json!({"sequence": sequence, "acquired_at": float(snapshot.acquired_at),
                                     "distance": reading["distance"], "speed": 0}));
                    first = Some(reading);
                    if rows.len() == 2 {
                        reason = "already_in_range".into();
                        break;
                    }
                }
                let (ended, failure) = {
                    let running = running.lock().unwrap();
                    (running.end_reason(), running.error())
                };
                if let Some(ended) = ended {
                    reason = failure.unwrap_or(ended);
                    break;
                }
            }
            Ok(())
        })();
        if let Err(exc) = body {
            error = Some(exc.described());
            reason = exc.described();
        }
        let recognition = match &worker {
            None => true,
            Some(worker) => {
                let mut worker = worker.lock().unwrap();
                worker.stop();
                worker.join(2.0).unwrap_or(false)
            }
        };
        shutdown.insert("recognition".into(), json!(recognition));
        shutdown.insert("source".into(), json!(recognition));
        if let Some(source) = &source && recognition
            && let Err(exc) = source.lock().unwrap_or_else(|e| e.into_inner()).close() {
            shutdown.insert("source".into(), json!(false));
            error = Some(exc);
        }
        let in_range = reason == "already_in_range";
        let result = json!({"state": if in_range { "recorded" } else { "blocked" }, "reason": reason,
            "final_stop_observed": in_range,
            "final_stop_distance": if in_range { rows.last().unwrap()["distance"].clone() } else { Value::Null },
            "stopped_images": rows, "input_requests": [], "mining_ready": false});
        let report = diagnostic.close(&shutdown, &result, error.as_deref(), 2.0).map_err(Exception::runtime)?;
        let mut out = result.as_object().unwrap().clone();
        out.insert("shutdown".into(), report["shutdown"].clone());
        out.insert("complete_diagnostics".into(), report["complete_diagnostics"].clone());
        out.insert("error".into(), json!(error));
        out.insert("report_path".into(), json!(path.join("report.json").display().to_string()));
        Ok(out)
    }

    /// One key through a fresh, ungated backend: true when its down and up were injected.
    fn press_once(&self, key: &str, session: &str, reason: &str) -> Result<(bool, bool), Exception> {
        let (width, height) = self.frame_size;
        let backend = Arc::new(RecordingInputBackend::new(BackendOptions { session_id: session.into(), layout_id: self.profile.clone(),
            width: width as i64, height: height as i64, record_capacity: 8, ..BackendOptions::default() })
            .map_err(|e| Exception::value(e.0))?);
        let dispatcher = (self.dispatcher_factory)(backend.clone(), None)?;
        let (down, up) = backend.press_key(key, &crate::scan_probe::reason(reason)).map_err(crate::scan_probe::input_exception)?;
        dispatcher.start()?;
        let deadline = monotonic() + 2.0;
        let delivered = loop {
            let done = crate::scan_probe::by_request(dispatcher.deliveries());
            if let (Some(pressed), Some(released)) = (done.get(&down.sequence), done.get(&up.sequence)) {
                break pressed.outcome == "injected" && released.outcome == "injected";
            }
            if monotonic() >= deadline {
                break false;
            }
            sleep(0.01);
        };
        let released = dispatcher.stop(2.0)?;
        Ok((delivered, released))
    }

    /// Get the game in front after a Windows interruption, for up to `wait` s (`stop` ends it
    /// early): the Alt + SetForegroundWindow step, else a left click on the first of
    /// FORWARD_SPOTS that Windows says is the game window itself (never on a popup or another
    /// app). The user (2026-11-29): a pop-up, usually bottom left, took the game out of the front.
    pub fn bring_game_forward_within(&self, stop: &Event, wait: f64) -> bool {
        if self.scope != "native" {
            return true;
        }
        let Some(hwnd) = self.window_id.split(':').nth(1).and_then(|h| h.parse::<isize>().ok()) else { return false };
        let until = monotonic() + wait;
        while !stop.is_set() && monotonic() < until {
            if game_in_front(&self.window_id, &self.refocused_at) {
                return true;
            }
            if click_forward(hwnd) == Some(true) {
                return true;
            }
            stop.wait(Some(2.0));
        }
        false
    }

    /// Close the galaxy map when it is up: N, else Escape, each checked on a fresh capture.
    /// With the map over the HUD nothing reads, so no routine can start (live: Auto-mine's
    /// closing N was refused and the map stayed up). Nothing is pressed when no map shows.
    pub fn close_map_with(&self, settle: f64) -> Result<Value, Exception> {
        let factory = self.source_factory()?;
        let capture = || -> Result<Option<RgbImage>, Exception> {
            let mut source = factory(0.5)?;
            let sample = source.next_sample(&Event::new());
            let _ = source.close();
            sample.map_err(Exception::runtime)?.map(|s| s.image().map_err(Exception::runtime)).transpose()
        };
        if !crate::galaxy_map::map_shown(capture()?.as_ref()) {
            return Ok(json!({"accepted": true, "reason": "map_not_open"}));
        }
        for key in ["N", "Escape"] {
            let (delivered, _) = self.press_once(key, "manual-close-map", "manual_close_map")?;
            if !delivered {
                return Ok(json!({"accepted": false, "reason": "close_map_key_not_delivered", "key": key}));
            }
            sleep(settle);
            if !crate::galaxy_map::map_shown(capture()?.as_ref()) {
                return Ok(json!({"accepted": true, "reason": "map_closed", "key": key}));
            }
        }
        Ok(json!({"accepted": false, "reason": "map_still_open"}))
    }
}

impl<S: Source + 'static> Runner for GuardedManualRoutines<S> {
    fn run(&self, name: &str, args: RunArgs) -> Result<Value, Exception> {
        let outcome = self.run_named(name, &args);
        let (result, error) = match &outcome {
            Ok(result) => (Some(result), None),
            Err(exc) => (None, Some(exc.described())),
        };
        Self::record_stop(&args.output, &args.cancel_file, result, error.as_deref());
        if let Some(db) = &self.stats_db {
            let _ = crate::stats::ingest(&args.output, db); // the history is a reading only: never fails a run
        }
        outcome
    }

    fn supports(&self, name: &str) -> bool {
        match name {
            // Auto-mine's scan passes are the visible scan's.
            "visible_scan" | "auto_mine" => self.supports_visible_scan(),
            // Any size: these read the HUD at its measured factor.
            "npc_fight" | "ship_change" | "travel" | "fly_to" | "ui_probe" | "gear_change" | "spectris_farm" => true,
            _ => false,
        }
    }

    fn has(&self, method: &str) -> bool {
        matches!(method, "close_map" | "stop_movement" | "bring_game_forward")
    }

    fn bring_game_forward(&self, stop: &Arc<Event>) -> bool {
        self.bring_game_forward_within(stop, 120.0)
    }

    fn close_map(&self) -> Result<Value, Exception> {
        self.close_map_with(2.0)
    }

    fn stop_movement(&self) -> Result<Value, Exception> {
        let (delivered, released) = self.press_once("PageDown", "manual-stop-movement", "manual_stop_movement")?;
        let accepted = released && delivered;
        Ok(json!({"accepted": accepted, "reason": if accepted { "stop_movement_sent" } else { "stop_movement_key_not_delivered" }}))
    }
}
