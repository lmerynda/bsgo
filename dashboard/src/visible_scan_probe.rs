//! One bounded stationary view: propose rocks, verify selection, scan once each
//! (`visible_scan_probe.py`).
//!
//! Deviations: Python's scene dicts are `Scene` and `Point`; a click proposal keeps only the
//! fields the pass reads (x, y, its frame's `unit`, and `selected` for an already selected
//! rock). The scene recognizer is the `SceneRecognizer` trait; Python's `ViewChanged` is
//! `Halt::ViewChanged`. The pass's shared variables (read by the input guard on the
//! dispatcher thread) live in one mutex.

use crate::diagnostics::{DiagnosticRun, Settings, write_json};
use crate::dialogs::{Dialog, dialog};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::hud_reader::Box4;
use crate::input::{ActionRecord, RecordingInputBackend};
use crate::native_input::DELIVERY_SECONDS;
use crate::manual_assist::{Reading, same_target, scan_scene_reading, target_reading};
use crate::pyjson::round_int;
use crate::recognition::{RecognitionResult, Recognizer, Sample, Source};
use crate::scan_probe::{Parts, by_request, monotonic, plain_deliveries, reason as context};
use crate::selected_scan_vision::read_selected_marker;
use crate::ship::DispatcherFactory;
use crate::state::{ObservationContext, Snapshot, SnapshotStore};
use crate::visible_scan_vision::{same_view, view_fingerprint, visible_rock_candidates};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// A point to click, in image pixels; `unit` scales native-px radii on larger 16:9 frames.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub x: i64,
    pub y: i64,
    pub unit: f64,
    /// The asteroid that was already selected when the pass began.
    pub selected: bool,
}

impl Point {
    pub fn new(x: i64, y: i64) -> Self {
        Point { x, y, unit: 1.0, selected: false }
    }
}

/// What one frame shows: rock proposals, an open dialog, the view fingerprint and the
/// selected asteroid's marker with its scan colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub candidates: Vec<Point>,
    pub dialog: Dialog,
    pub fingerprint: Option<Vec<u8>>,
    pub marker: Option<Box4>,
    pub scan_state: String,
    pub resource: Option<String>,
}

/// Within `radius` native px; larger 16:9 frames scale it by the point's `unit`.
pub fn nearby(point: &Point, other: (f64, f64), radius: f64) -> bool {
    let radius = radius * point.unit;
    (point.x as f64 - other.0).powi(2) + (point.y as f64 - other.1).powi(2) <= radius * radius
}

fn at(point: &Point) -> (f64, f64) {
    (point.x as f64, point.y as f64)
}

/// `follow`: move the candidate onto the matched marker, so a view turning slowly after the
/// selecting click keeps matching from frame to frame.
pub fn marker_matches(scene: &Scene, candidate: &mut Point, follow: bool) -> bool {
    let Some(b) = scene.marker else { return false };
    let centre = ((b.0 + b.2) as f64 / 2.0, (b.1 + b.3) as f64 / 2.0);
    if !nearby(candidate, centre, 60.0) {
        return false;
    }
    if follow {
        (candidate.x, candidate.y) = (round_int(centre.0), round_int(centre.1));
    }
    true
}

pub fn hud_scale(result: &RecognitionResult) -> Option<f64> {
    let field = result.fields.get("hud_scale").filter(|f| f.valid)?;
    field.value.as_object()?.get("scale")?.as_f64()
}

/// The proposal to click next: spread over the view, skipping far clusters.
///
/// The first is the largest; after that, the one farthest from every point already clicked,
/// so one clump does not take the whole pass. Proposals within `far_radius` native px of a
/// rock read beyond scanner range are skipped: live, the largest proposals were all one
/// cluster at 4.5-5.2 km. Proposals within `shun_radius` of a click that left a
/// non-asteroid selected are skipped too: live in Hatir, 20 of 32 clicks of a pass fell on
/// the texture of one planetoid (no HP to mine), 3-5 s each.
pub fn next_candidate(candidates: &[Point], attempted: &[Point], far: &[Point], far_radius: f64, shunned: &[Point],
                      shun_radius: f64) -> Option<Point> {
    let open: Vec<&Point> = candidates.iter().filter(|p| !attempted.iter().any(|a| nearby(p, at(a), 55.0))
        && !far.iter().any(|f| nearby(p, at(f), far_radius)) && !shunned.iter().any(|o| nearby(p, at(o), shun_radius)))
        .collect();
    if open.is_empty() || attempted.is_empty() {
        return open.first().map(|p| (*p).clone());
    }
    let spread = |p: &Point| attempted.iter().map(|a| (p.x - a.x).pow(2) + (p.y - a.y).pow(2)).min().unwrap();
    // Python's max(): the first of equals.
    let mut best = open[0];
    for p in &open[1..] {
        if spread(p) > spread(best) {
            best = p;
        }
    }
    Some(best.clone())
}

/// `next_candidate` with Python's default radii (250 and 400 native px).
pub fn next_candidate_default(candidates: &[Point], attempted: &[Point], far: &[Point], shunned: &[Point]) -> Option<Point> {
    next_candidate(candidates, attempted, far, 250.0, shunned, 400.0)
}

/// Handed every frame the pass reads, with its acquisition time.
pub type OnImage = Arc<dyn Fn(&RgbImage, f64) + Send + Sync>;

/// Reads a frame's HUD fields and keeps the frame's `Scene`, found again by snapshot.
pub trait SceneRecognizer<T>: Send + Sync {
    fn recognize(&self, sample: &T) -> Result<RecognitionResult, String>;
    fn scene_for(&self, snapshot: &Snapshot) -> Option<Scene>;
}

type Proposals = (Option<Vec<u8>>, Vec<Point>);

struct Lanes {
    scale: Option<f64>,
    proposals: Option<Proposals>,
    pending: Option<JoinHandle<Proposals>>,
}

/// Keep pixel proposals paired with their acquisition, outside JSON fields.
///
/// Live 4K, one frame took 1.45 s read in series (rock proposals .71 s, HUD .48 s, selected
/// marker .37 s), and every click waited on it. Now the HUD readers and the marker run side
/// by side (the marker at the last frame's HUD scale, kept only when this frame confirms a
/// selected asteroid at that scale), and the rock proposals have a lane of their own,
/// always on the newest frame: a scene takes the latest finished ones (a frame old, where
/// they used to be 1.45 s old). Only when the view has moved past them does the frame wait
/// for proposals of its own view. They are not reused longer: within one view the selecting
/// clicks turn the ship slowly, and live a frame's proposals stopped matching within 20 frames.
pub struct VisibleSceneRecognizer<T> {
    recognizer: Mutex<Recognizer<T>>,
    on_image: Option<OnImage>,
    lanes: Mutex<Lanes>,
    scenes: Mutex<VecDeque<(u64, f64, Scene)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl<T: Sample> VisibleSceneRecognizer<T> {
    pub fn new(recognizer: Recognizer<T>, on_image: Option<OnImage>) -> Self {
        VisibleSceneRecognizer { recognizer: Mutex::new(recognizer), on_image,
            lanes: Mutex::new(Lanes { scale: None, proposals: None, pending: None }), scenes: Mutex::new(VecDeque::new()) }
    }

    pub fn propose(image: &RgbImage, fingerprint: Option<Vec<u8>>) -> Proposals {
        let unit = image.width() as f64 / 2560.0;
        (fingerprint, visible_rock_candidates(image).into_iter()
            .map(|row| Point { x: row.x, y: row.y, unit, selected: false }).collect())
    }

    /// The newest frame's scene (Python's `scenes[-1][2]`).
    pub fn last_scene(&self) -> Option<Scene> {
        lock(&self.scenes).back().map(|(_, _, scene)| scene.clone())
    }

    fn joined(handle: JoinHandle<Proposals>) -> Result<Proposals, String> {
        handle.join().map_err(|_| "rock proposals failed".to_string())
    }
}

impl<T: Sample> SceneRecognizer<T> for VisibleSceneRecognizer<T> {
    fn recognize(&self, sample: &T) -> Result<RecognitionResult, String> {
        let image = Arc::new(sample.image()?);
        if let Some(on_image) = &self.on_image {
            on_image(&image, sample.acquired_at());
        }
        let mut lanes = lock(&self.lanes);
        let guess = lanes.scale;
        let (result, speculative, proposals) = std::thread::scope(|scope| -> Result<_, String> {
            let hud = scope.spawn(|| (lock(&self.recognizer))(sample));
            let early = guess.map(|g| {
                let image = &image;
                scope.spawn(move || read_selected_marker(image, true, Some(g)))
            });
            let fingerprint = view_fingerprint(&image);
            if lanes.pending.as_ref().is_some_and(JoinHandle::is_finished) {
                lanes.proposals = Some(Self::joined(lanes.pending.take().unwrap())?);
            }
            if lanes.pending.is_none() {
                let (image, fingerprint) = (image.clone(), fingerprint.clone());
                lanes.pending = Some(std::thread::Builder::new().name("proposals".into())
                    .spawn(move || Self::propose(&image, fingerprint)).map_err(|e| e.to_string())?);
            }
            if !lanes.proposals.as_ref().is_some_and(|p| same_view(p.0.as_deref(), fingerprint.as_deref())) {
                let pending = Self::joined(lanes.pending.take().unwrap())?;
                lanes.proposals = Some(if same_view(pending.0.as_deref(), fingerprint.as_deref()) {
                    pending
                } else {
                    // Those were an older frame's.
                    Self::propose(&image, fingerprint.clone())
                });
            }
            let result = hud.join().map_err(|_| "recognizer failed".to_string())??;
            let speculative = early.map(|e| e.join().map_err(|_| "selected marker failed".to_string())).transpose()?;
            Ok((result, speculative, lanes.proposals.clone().unwrap()))
        })?;
        let verified = result.fields.get("asteroid_selected").is_some_and(|s| s.valid
            && s.observed_at == sample.acquired_at() && s.value == json!(true));
        lanes.scale = hud_scale(&result);
        let (marker, classification) = match speculative {
            Some((box_, classification, _)) if verified && guess == lanes.scale => (box_, classification),
            _ => {
                let (box_, classification, _) = read_selected_marker(&image, verified, lanes.scale);
                (box_, classification)
            }
        };
        let scene = Scene { candidates: proposals.1, dialog: dialog(Some(&image), lanes.scale), fingerprint: proposals.0,
            marker, scan_state: classification.as_ref().map_or("unknown", |c| c.scan_state).into(),
            resource: classification.and_then(|c| c.resource).map(str::to_string) };
        drop(lanes);
        let mut scenes = lock(&self.scenes);
        if scenes.len() == 8 {
            scenes.pop_front();
        }
        scenes.push_back((sample.acquisition_sequence(), sample.acquired_at(), scene));
        Ok(result)
    }

    fn scene_for(&self, snapshot: &Snapshot) -> Option<Scene> {
        lock(&self.scenes).iter().rev().find(|(sequence, at, _)| *sequence == snapshot.acquisition_sequence
            && *at == snapshot.acquired_at).map(|(_, _, scene)| scene.clone())
    }
}

/// Builds the pass's scene recognizer from the HUD recognizer and the `on_image` hook.
pub type SceneRecognizerFactory<T> = Box<dyn FnOnce(Recognizer<T>, Option<OnImage>) -> Arc<dyn SceneRecognizer<T>>>;

/// The default scene recognizer factory.
pub fn visible_scene_recognizer<T: Sample + 'static>() -> SceneRecognizerFactory<T> {
    Box::new(|recognizer, on_image| Arc::new(VisibleSceneRecognizer::new(recognizer, on_image)))
}

/// `stop_when(row)`: end the pass at the first scanned row it accepts.
pub type StopWhen = Box<dyn Fn(&Map<String, Value>) -> bool + Send>;

/// `run_visible_scan_pass(...)`'s keyword arguments past the factories, with Python's defaults.
pub struct VisibleScanOptions {
    pub profile: String,
    pub expected_window_id: String,
    pub frame_size: (u32, u32),
    /// The pinned scene; only its `context.layout` is read. None: the profile's layout.
    pub expected_scene: Option<Value>,
    pub configuration: Value,
    pub scope: String,
    pub safe_scene_assessed: bool,
    pub cancel_file: Option<PathBuf>,
    pub stop_when: Option<StopWhen>,
    pub unchanged_after: f64,
    pub confirm: bool,
    pub colour_within: Option<f64>,
    pub z_again: f64,
    pub z_presses: i64,
    pub skip: Vec<(i64, i64)>,
    pub scan_within: Option<f64>,
    pub give_up_after: u32,
    pub on_image: Option<OnImage>,
    /// Blind: Z this many seconds after each click lands, with no check that a rock got selected,
    /// and on to the next rock. None: Z only on a verified newly selected asteroid.
    pub blind_z_after: Option<f64>,
}

/// Seconds after a click by which an image shows nothing newly selected: the click missed.
/// Live 2026-12-24 at 4K, 125 selecting clicks showed the new target in images taken 0.24-0.57 s
/// after the click (p90), 4 later than 0.7 s; at 1.2 s each of 127 misses held the pass ~1.8 s.
pub const UNCHANGED_AFTER: f64 = 0.7;

/// Blind scans press Z this long after the click lands. A miss costs nothing (the user,
/// 2026-12-25: a Z on no valid target has no penalty); a Z before the game selected the rock
/// scans the previous target instead. Live 2026-12-24 frames showed selections 0.24-0.57 s after
/// the click, capture and reading included, so the game itself selects sooner.
pub const BLIND_Z_AFTER: f64 = 0.3;

/// Fresh frames a blind pass reads for new rocks before it ends with none left to click.
pub const BLIND_DRY_LOOKS: u32 = 3;

impl VisibleScanOptions {
    pub fn new(profile: &str, expected_window_id: &str, frame_size: (u32, u32), expected_scene: Option<Value>) -> Self {
        VisibleScanOptions {
            profile: profile.into(), expected_window_id: expected_window_id.into(), frame_size, expected_scene,
            configuration: json!({}), scope: "native".into(), safe_scene_assessed: false, cancel_file: None, stop_when: None,
            unchanged_after: UNCHANGED_AFTER, confirm: false, colour_within: None, z_again: 2.5, z_presses: 3, skip: Vec::new(),
            scan_within: None, give_up_after: 10, on_image: None, blind_z_after: None,
        }
    }
}

/// Why a pass step stopped: Python's `ViewChanged` or any other error's text.
#[derive(Debug, Clone, PartialEq)]
pub enum Halt {
    /// The view moved between frames (camera move, or a click that steered).
    ViewChanged,
    /// Python's `ClickWithheld`: the click's own guard refused the press, nothing was clicked.
    ClickWithheld,
    Error(String),
}

impl Halt {
    pub fn text(&self) -> String {
        match self {
            Halt::ViewChanged => "view_changed_restart_scan".into(),
            Halt::ClickWithheld => "click_withheld".into(),
            Halt::Error(text) => text.clone(),
        }
    }
}

fn halt(text: &str) -> Halt {
    Halt::Error(text.into())
}

/// What the input guard reads while the pass runs.
#[derive(Default)]
struct Shared {
    context: Option<ObservationContext>,
    fingerprint: Option<Vec<u8>>,
    candidate: Option<Point>,
    /// A dialog's No / Cancel the pass may click.
    dismiss: Option<(i64, i64)>,
    pin: Option<Reading>,
    request_at: Option<f64>,
}

struct Pass<T> {
    expected_window_id: String,
    frame_size: (u32, u32),
    layout: String,
    confirm: bool,
    blind: bool,
    cancel_path: Option<PathBuf>,
    store: Arc<SnapshotStore>,
    recognizer: Arc<dyn SceneRecognizer<T>>,
    shared: Mutex<Shared>,
    sequence: Mutex<u64>,
    healthy_at: Mutex<f64>,
}

fn number(reading: &Reading, name: &str) -> f64 {
    reading.get(name).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

impl<T> Pass<T> {
    fn canceled(&self) -> bool {
        self.cancel_path.as_deref().is_some_and(Path::exists)
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    fn current(&self, snapshot: Option<&Snapshot>) -> Result<Scene, Halt> {
        if self.canceled() {
            return Err(halt("cancel_requested"));
        }
        let reading = scan_scene_reading(snapshot, monotonic(), true);
        let scene = snapshot.and_then(|s| self.recognizer.scene_for(s));
        let (context, fingerprint) = {
            let shared = self.shared();
            (shared.context.clone(), shared.fingerprint.clone())
        };
        let (Some(snapshot), Some(_), Some(scene)) = (snapshot, reading, scene) else {
            return Err(halt("fresh_stopped_scene_with_half_hull_required"));
        };
        if snapshot.window_id != self.expected_window_id || snapshot.frame_size != self.frame_size
            || context.is_some_and(|c| snapshot.context() != c) || self.layout != snapshot.layout {
            return Err(halt("fresh_stopped_scene_with_half_hull_required"));
        }
        if fingerprint.is_some() && !same_view(fingerprint.as_deref(), scene.fingerprint.as_deref()) {
            return Err(Halt::ViewChanged);
        }
        Ok(scene)
    }

    /// A frame that could not be captured or read is skipped, up to 2 s of them in a row.
    /// Live, one occluded capture (a window over the game's corner) ended a 37 s pass; live
    /// 2026-12-13 in Hatir one frame without a readable hull or speed (the HUD factor misread)
    /// ended three passes after 1, 2 and 5 clicks.
    fn unreadable(&self, snapshot: &Snapshot) -> bool {
        let mut healthy_at = lock(&self.healthy_at);
        if snapshot.healthy && scan_scene_reading(Some(snapshot), monotonic(), true).is_some() {
            *healthy_at = monotonic();
            return false;
        }
        monotonic() - *healthy_at < 2.0
    }

    fn wait(&self) -> Result<Option<Arc<Snapshot>>, Halt> {
        let sequence = *lock(&self.sequence);
        let snapshot = self.store.wait_for_sequence(sequence, 0.05).map_err(|e| Halt::Error(e.0))?;
        if let Some(snapshot) = &snapshot {
            *lock(&self.sequence) = snapshot.sequence;
        }
        Ok(snapshot)
    }

    /// After a click turned the view: wait for still frames, then re-read the rocks.
    fn settle(&self) -> Result<(Arc<Snapshot>, Scene), Halt> {
        let (mut previous, mut still, deadline): (Option<Option<Vec<u8>>>, u32, f64) = (None, 0, monotonic() + 6.0);
        while monotonic() < deadline {
            if self.canceled() {
                return Err(halt("cancel_requested"));
            }
            let Some(snapshot) = self.wait()? else { continue };
            if self.unreadable(&snapshot) {
                continue;
            }
            self.shared().fingerprint = None; // no view guard while the view settles
            let scene = self.current(Some(&snapshot))?;
            still = if previous.as_ref().is_some_and(|p| same_view(p.as_deref(), scene.fingerprint.as_deref())) { still + 1 } else { 0 };
            previous = Some(scene.fingerprint.clone());
            if still >= 2 {
                self.shared().fingerprint = scene.fingerprint.clone();
                return Ok((snapshot, scene));
            }
        }
        Err(halt("view_did_not_settle"))
    }

    fn next_image(&self, deadline: f64, end_reason: &dyn Fn() -> Option<String>) -> Result<(Arc<Snapshot>, Scene), Halt> {
        while monotonic() < deadline {
            if self.canceled() {
                return Err(halt("cancel_requested"));
            }
            if let Some(snapshot) = self.wait()? {
                if self.unreadable(&snapshot) {
                    continue;
                }
                let scene = self.current(Some(&snapshot))?;
                // Compare frame to frame: a selecting click turns the ship slowly (live 4K:
                // ~0.7 mean per frame, past 3 against the first frame within 5 s), while a
                // camera move still jumps in one frame.
                let mut shared = self.shared();
                if shared.fingerprint.is_some() {
                    shared.fingerprint = scene.fingerprint.clone();
                }
                return Ok((snapshot, scene));
            }
            if let Some(end) = end_reason() {
                return Err(Halt::Error(format!("recognition_ended:{end}")));
            }
        }
        Err(halt("fresh_image_timeout"))
    }

    fn guard(&self, record: &ActionRecord) -> bool {
        if record.kind == "key_up" {
            return record.key.as_deref() == Some("Z");
        }
        let (request_at, candidate, pin) = {
            let shared = self.shared();
            (shared.request_at, shared.candidate.clone(), shared.pin.clone())
        };
        if request_at.is_none_or(|at| !(0.0 <= monotonic() - at && monotonic() - at < 1.0)) {
            return false;
        }
        let snapshot = self.store.latest();
        if self.blind && record.kind == "key_down" {
            // No view check: a selecting click turns the ship a little before Z goes.
            return record.key.as_deref() == Some("Z") && !self.canceled() && snapshot.is_some_and(|s|
                s.window_id == self.expected_window_id && s.frame_size == self.frame_size && s.layout == self.layout);
        }
        let Ok(scene) = self.current(snapshot.as_deref()) else { return false };
        let dismiss = self.shared().dismiss;
        if record.kind == "mouse_click" && let Some(no) = dismiss {
            return record.x == Some(no.0) && record.y == Some(no.1) && scene.dialog == (Dialog::TwoButton { no });
        }
        let Some(mut candidate) = candidate else { return false };
        if record.kind == "mouse_click" {
            return record.x == Some(candidate.x) && record.y == Some(candidate.y)
                && (scene.candidates.iter().any(|p| nearby(&candidate, at(p), 25.0))
                    || candidate.selected && marker_matches(&scene, &mut candidate, false));
        }
        let Ok(reading) = target_reading(snapshot.as_deref(), monotonic(), true, true, true) else { return false };
        let z = record.kind == "key_down" && record.key.as_deref() == Some("Z");
        let distance = number(&reading, "distance");
        if !self.confirm {
            return z && same_target(pin.as_ref(), Some(&reading)) && distance <= 4000.0;
        }
        z && same_target(pin.as_ref(), Some(&reading))
            && pin.as_ref().is_some_and(|p| (number(p, "distance") - distance).abs() <= 5.0)
            && distance <= 4000.0 && marker_matches(&scene, &mut candidate, false)
    }

    /// `marker_matches` on the pass's candidate, which the guard reads too.
    fn candidate_matches(&self, scene: &Scene, follow: bool) -> bool {
        let mut shared = self.shared();
        shared.candidate.as_mut().is_some_and(|c| marker_matches(scene, c, follow))
    }

    fn candidate(&self) -> Point {
        self.shared().candidate.clone().expect("candidate")
    }
}

fn progress_value(progress: &Map<String, Value>, rows: &[Map<String, Value>]) -> Value {
    let mut value = progress.clone();
    value.insert("rows".into(), Value::Array(rows.iter().cloned().map(Value::Object).collect()));
    Value::Object(value)
}

fn count(progress: &mut Map<String, Value>, name: &str) {
    let next = progress.get(name).and_then(Value::as_i64).unwrap_or(0) + 1;
    progress.insert(name.into(), json!(next));
}

/// `confirm`: wait for two matching readings before Z and for the scan colour after it. Off
/// (the default) one reading of a newly selected asteroid is enough and the pass moves on
/// right after Z; the colours are read off the rocks later (Auto-mine picks by colour). Live,
/// per scanned rock the waits took 3.5 s before Z and 5.7 s after it.
///
/// `colour_within`: without `confirm`, still wait for the scan colour of a rock this near
/// (metres), so `stop_when` can end the pass on a wanted rock in firing range.
///
/// A watched rock (`confirm`, or within `colour_within`) whose colour has not shown `z_again`
/// seconds after Z gets Z again, up to `z_presses` in all: no energy check comes first.
///
/// `skip`: points not to click. `scan_within`: rocks farther than this get no Z (status
/// beyond_reach). `give_up_after`: this many clicks in a row that select nothing end the
/// pass (reason nothing_selectable). `on_image(image, acquired_at)`: handed every frame the
/// pass reads. `stop_when(row)`: end the pass at the first scanned row it accepts.
pub fn run_visible_scan_pass<S, F, R>(output: &Path, source_factory: F, recognizer_factory: R,
                                      dispatcher_factory: &DispatcherFactory,
                                      scene_recognizer_factory: SceneRecognizerFactory<S::Item>,
                                      options: VisibleScanOptions) -> Result<Map<String, Value>, Exception>
where S: Source + 'static, F: FnOnce() -> Result<S, Exception>, R: FnOnce() -> Result<Recognizer<S::Item>, Exception> {
    let mut o = options;
    let (width, height) = o.frame_size;
    if !o.safe_scene_assessed || width < 2560 || width * 9 != height * 16 || (o.scope != "native" && o.scope != "synthetic") {
        return Err(Exception::value("assessed_native_stopped_view_required"));
    }
    let cancel_path = o.cancel_file.clone();
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    for (k, v) in [("maximum_candidates", json!(32)), ("scanner_range", json!(4000)), ("safe_scene_assessed", json!(true)),
                   ("navigation_enabled", json!(false))] {
        configuration.insert(k.into(), v);
    }
    // One frame per pass: live, passes kept their first 640 (53 GB of PNGs in three days).
    let diagnostic = DiagnosticRun::new(output, &format!("{}_visible_scan_pass", o.scope), &Value::Object(configuration),
        Settings { max_frames: Some(1), ..Settings::default() }).map_err(Exception::runtime)?;
    let store = Arc::new(SnapshotStore::new(256).expect("capacity"));
    let mut parts: Parts<S> = Parts::default();
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    let mut attempted: Vec<Point> = o.skip.iter().map(|&(x, y)| Point::new(x, y)).collect();
    let (mut far, mut shunned): (Vec<Point>, Vec<Point>) = (Vec::new(), Vec::new());
    let mut progress = Map::new();
    for (k, v) in [("rows", json!([])), ("clicks_sent", json!(0)), ("scan_inputs_sent", json!(0)), ("view_settles", json!(0)),
                   ("scope", json!("current_stopped_view"))] {
        progress.insert(k.into(), v);
    }
    let mut result = Map::new();
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("visible_scan", json!({})),
                   ("mining_ready", json!(false))] {
        result.insert(k.into(), v);
    }
    let mut shutdown = Map::new();
    let mut error: Option<String> = None;
    let layout = o.expected_scene.as_ref().map_or(o.profile.clone(),
        |scene| scene["context"]["layout"].as_str().unwrap_or_default().to_string());
    let publish = |phase: &str, progress: &Map<String, Value>, rows: &[Map<String, Value>]| {
        diagnostic.update_execution(Update { phase: Some(phase.into()), visible_scan: Some(progress_value(progress, rows)),
            progress: Some(format!("{} candidates checked; {} scan inputs sent", rows.len(), progress["scan_inputs_sent"])),
            processing: Some("checking visible rock selections and resource colors".into()),
            waiting_for: Some("fresh stopped images and matching selected asteroid marker".into()),
            expected_next_step: Some("finish this view or stop; move the camera before starting another pass".into()),
            ..Update::default() });
    };
    let mut pass: Option<Arc<Pass<S::Item>>> = None;

    let body = (|| -> Result<(), Halt> {
        let exception = |e: Exception| Halt::Error(e.message);
        let source = source_factory().map_err(exception)?;
        let recognizer = scene_recognizer_factory(recognizer_factory().map_err(exception)?, o.on_image.take());
        let run = Arc::new(Pass { expected_window_id: o.expected_window_id.clone(), frame_size: o.frame_size,
            layout: layout.clone(), confirm: o.confirm, blind: o.blind_z_after.is_some(), cancel_path: cancel_path.clone(), store: store.clone(),
            recognizer: recognizer.clone(), shared: Mutex::new(Shared::default()), sequence: Mutex::new(0),
            healthy_at: Mutex::new(monotonic()) });
        pass = Some(run.clone());
        let guarded = run.clone();
        let reading = recognizer.clone();
        parts.start(&diagnostic, &store, &format!("visible-{}", diagnostic.journal.run_id), &o.profile, o.frame_size, source,
                    Box::new(move |sample: &S::Item| reading.recognize(sample)),
                    Arc::new(move |record: &ActionRecord| guarded.guard(record))).map_err(exception)?;
        publish("baseline", &progress, &rows);
        parts.start_worker().map_err(exception)?;
        let worker = parts.worker.clone();
        let end_reason = move || worker.as_ref().and_then(|w| lock(w).end_reason());
        let (snapshot, scene) = run.next_image(monotonic() + 4.0, &end_reason)?;
        {
            let mut shared = run.shared();
            shared.context = Some(snapshot.context());
            shared.fingerprint = scene.fingerprint.clone();
        }
        let (mut snapshot, mut scene) = run.next_image(monotonic() + 4.0, &end_reason)?;
        let dispatcher = parts.start_dispatcher(&diagnostic, dispatcher_factory).map_err(exception)?;
        let backend: Arc<RecordingInputBackend> = parts.backend().clone();
        let delivered = |requests: &[ActionRecord], deadline: f64| -> Result<f64, Halt> {
            while monotonic() < deadline {
                if run.canceled() {
                    return Err(halt("cancel_requested"));
                }
                let indexed = by_request(dispatcher.deliveries());
                let linked: Vec<_> = requests.iter().map(|r| indexed.get(&r.sequence)).collect();
                if linked.iter().all(Option::is_some) {
                    if let [Some(only)] = linked[..]
                        && only.kind == "mouse_click" && only.outcome == "skipped_dependency" {
                        return Err(Halt::ClickWithheld);
                    }
                    if linked.iter().any(|d| d.unwrap().outcome != "injected") {
                        return Err(halt("input_not_delivered"));
                    }
                    return Ok(linked.iter().map(|d| d.unwrap().at).fold(f64::NEG_INFINITY, f64::max));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(halt("input_delivery_timeout"))
        };
        let overall = monotonic() + 240.0;
        // An asteroid already selected and not yet scanned goes first, at its marker. Live, by
        // the Exrun outpost the rock proposals were ships and structures, and the one rock the
        // player had selected, readable on the card, was never scanned.
        let mut selected = scene.marker.filter(|_| scene.scan_state != "scanned").map(|b| Point {
            x: round_int((b.0 + b.2) as f64 / 2.0), y: round_int((b.1 + b.3) as f64 / 2.0), unit: 1.0, selected: true });
        let mut misses = 0u32;
        let mut dry_looks = 0u32;
        let mut dismissed = 0u32;
        // The limit is on this pass's own candidates: live 2026-12-25 in Hatir a blind pass clicked 32
        // rocks, the next one began with those 32 as its skip list, ended at once and the run turned
        // away from a dense view.
        let skipped = attempted.len();
        while attempted.len().saturating_sub(skipped) < 32 && monotonic() < overall {
            let candidate = match selected.take() {
                Some(point) => point,
                None => match next_candidate_default(&scene.candidates, &attempted, &far, &shunned) {
                    Some(point) => point,
                    None if o.blind_z_after.is_some() && dry_looks < BLIND_DRY_LOOKS => {
                        // Rock proposals differ frame to frame: live 2026-12-25 a new pass 2 s
                        // later found 1-5 more rocks in the same view, 18 passes in 85 s.
                        dry_looks += 1;
                        (snapshot, scene) = run.next_image(monotonic() + 3.0, &end_reason)?;
                        continue;
                    }
                    None => break,
                },
            };
            dry_looks = 0;
            run.shared().candidate = Some(candidate.clone());
            attempted.push(candidate.clone());
            let mut row = Map::new();
            row.insert("point".into(), json!([candidate.x, candidate.y]));
            row.insert("status".into(), json!("selecting"));
            row.insert("resource".into(), Value::Null);
            rows.push(row);
            macro_rules! row {
                () => {
                    rows.last_mut().unwrap()
                };
            }
            if run.candidate_matches(&scene, false) && scene.scan_state == "scanned" {
                row!().insert("status".into(), json!("already_scanned"));
                row!().insert("resource".into(), json!(scene.resource));
                publish("selecting", &progress, &rows);
                (snapshot, scene) = run.next_image(monotonic() + 3.0, &end_reason)?;
                continue;
            }
            if let Dialog::TwoButton { no } = scene.dialog && o.blind_z_after.is_some() && dismissed < 3 {
                // Blind Z on a rock already scanned offers a mining ship for it (live 2026-12-25:
                // "CALL MINING SHIP ... COST: 100.0", Cancel / Order) and no scan counts while it
                // is up: answer Cancel, the left button, and go on. Never Order, never the exit prompt.
                rows.pop();
                attempted.pop();
                dismissed += 1;
                {
                    let mut shared = run.shared();
                    shared.dismiss = Some(no);
                    shared.request_at = Some(monotonic());
                }
                let click = backend.click_mouse(no.0, no.1, "left", &context("dialog_no"))
                    .map_err(|e| Halt::Error(e.message().to_string()))?;
                let answered = delivered(&[click], monotonic() + DELIVERY_SECONDS);
                run.shared().dismiss = None;
                match answered {
                    Ok(_) | Err(Halt::ClickWithheld) => count(&mut progress, "dialogs_dismissed"),
                    Err(other) => return Err(other),
                }
                publish("selecting", &progress, &rows);
                (snapshot, scene) = run.next_image(monotonic() + 3.0, &end_reason)?;
                continue;
            }
            if scene.dialog != Dialog::Closed {
                // A game dialog (live: a squadron invitation) answers to clicks: never click into it.
                rows.pop();
                result.insert("state".into(), json!("recorded"));
                result.insert("reason".into(), json!("dialog_open"));
                break;
            }
            publish("selecting", &progress, &rows);
            let before = target_reading(Some(&snapshot), monotonic(), true, true, true).ok();
            run.shared().request_at = Some(monotonic());
            let click = backend.click_mouse(candidate.x, candidate.y, "left", &context("visible_rock_candidate"))
                .map_err(|e| Halt::Error(e.message().to_string()))?;
            let clicked_at = match delivered(&[click], monotonic() + DELIVERY_SECONDS) {
                Ok(at) => at,
                Err(Halt::ClickWithheld) => {
                    // The click's guard saw the rock gone or the image stale and withheld the
                    // press (live: recognition at 2 s a frame under CPU load). Read a fresh image
                    // and try the rock again; repeated withholds count as misses so the pass ends.
                    row!().insert("status".into(), json!("click_withheld"));
                    attempted.pop();
                    misses += 1;
                    if misses >= o.give_up_after {
                        result.insert("state".into(), json!("recorded"));
                        result.insert("reason".into(), json!("nothing_selectable"));
                        break;
                    }
                    publish("selecting", &progress, &rows);
                    (snapshot, scene) = run.next_image(monotonic() + 3.0, &end_reason)?;
                    continue;
                }
                Err(other) => return Err(other),
            };
            count(&mut progress, "clicks_sent");
            if let Some(after) = o.blind_z_after {
                // Follow the process, catch errors later (the user, 2026-12-25): Z whatever the
                // click selected; a miss costs nothing and the quest counter tells the rate.
                while monotonic() < clicked_at + after {
                    if run.canceled() {
                        return Err(halt("cancel_requested"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                run.shared().request_at = Some(monotonic());
                let (down, up) = backend.press_key("Z", &context("blind_visible_rock"))
                    .map_err(|e| Halt::Error(e.message().to_string()))?;
                match delivered(&[down, up], monotonic() + DELIVERY_SECONDS) {
                    Ok(_) => {
                        count(&mut progress, "scan_inputs_sent");
                        count(row!(), "z");
                        row!().insert("status".into(), json!("scan_sent_blind"));
                    }
                    Err(Halt::Error(text)) if text == "input_not_delivered" => {
                        row!().insert("status".into(), json!("z_withheld"));
                    }
                    Err(other) => return Err(other),
                }
                publish("selecting", &progress, &rows);
                match run.next_image(monotonic() + 3.0, &end_reason) {
                    Ok(next) => (snapshot, scene) = next,
                    Err(Halt::ViewChanged) => {
                        // A click on debris steers the ship: settle and go on with the new view.
                        if progress["view_settles"].as_i64().unwrap() >= 8 {
                            return Err(Halt::ViewChanged);
                        }
                        count(&mut progress, "view_settles");
                        (snapshot, scene) = run.settle()?;
                    }
                    Err(other) => return Err(other),
                }
                continue;
            }
            let deadline = monotonic() + 4.0;
            let mut first: Option<Reading> = None;
            let mut pin: Option<Reading> = None;
            run.shared().pin = None;
            let mut turned = false;
            while monotonic() < deadline {
                match run.next_image(deadline + 2.0, &end_reason) {
                    Ok(next) => (snapshot, scene) = next,
                    Err(Halt::ViewChanged) => {
                        turned = true;
                        break;
                    }
                    Err(other) => return Err(other),
                }
                let reading = target_reading(Some(&snapshot), monotonic(), true, true, true);
                let same_as_before = match (&reading, &before) {
                    (Err(_), None) => true,
                    (Ok(reading), Some(before)) => same_target(Some(before), Some(reading))
                        && (number(before, "distance") - number(reading, "distance")).abs() <= 5.0,
                    _ => false,
                };
                if !candidate.selected && snapshot.acquired_at > clicked_at + o.unchanged_after && same_as_before {
                    // The click selected nothing new (a star, a ship part, debris): next.
                    // Live, four in five clicks did this and each waited the full 4 s.
                    count(&mut progress, "nothing_selected");
                    break;
                }
                if !o.confirm && snapshot.acquired_at > clicked_at && let Ok(reading) = &reading
                    && (before.is_none() || candidate.selected || !same_target(before.as_ref(), Some(reading))) {
                    pin = Some(reading.clone()); // a newly selected asteroid: enough
                    break;
                }
                let Some(reading) = reading.ok().filter(|_| snapshot.acquired_at > clicked_at && run.candidate_matches(&scene, true))
                else {
                    first = None;
                    continue;
                };
                if let Some(first) = &first && same_target(Some(first), Some(&reading))
                    && (number(first, "distance") - number(&reading, "distance")).abs() <= 5.0 {
                    pin = Some(reading);
                    break;
                }
                first = Some(reading);
            }
            if turned {
                // Live: a click on unselectable debris steers the ship and turned the view,
                // which ended the pass. Give that rock up, let the view settle and go on with
                // the rocks the settled view shows.
                if progress["view_settles"].as_i64().unwrap() >= 8 {
                    return Err(Halt::ViewChanged);
                }
                count(&mut progress, "view_settles");
                row!().insert("status".into(), json!("view_turned_by_click"));
                publish("settling", &progress, &rows);
                (snapshot, scene) = run.settle()?;
                continue;
            }
            run.shared().pin = pin.clone();
            misses = if pin.is_none() { misses + 1 } else { 0 };
            match &pin {
                None => {
                    row!().insert("status".into(), json!("selection_unverified"));
                    let selected_ = snapshot.fields.get("asteroid_selected");
                    let distance = snapshot.fields.get("distance");
                    // Something with a range on the card is selected, and it is not an asteroid.
                    if selected_.is_some_and(|s| s.valid && s.value == json!(false))
                        && distance.is_some_and(|d| d.valid && d.value.is_number()) {
                        shunned.push(run.candidate());
                    }
                    if misses >= o.give_up_after {
                        result.insert("state".into(), json!("recorded"));
                        result.insert("reason".into(), json!("nothing_selectable"));
                        break;
                    }
                }
                Some(pin) if number(pin, "distance") > 4000.0 => {
                    row!().insert("status".into(), json!("outside_scanner_range"));
                    row!().insert("distance".into(), pin["distance"].clone());
                    far.push(run.candidate());
                }
                Some(pin) if o.scan_within.is_some_and(|w| number(pin, "distance") > w) && scene.scan_state != "scanned" => {
                    row!().insert("status".into(), json!("beyond_reach"));
                    row!().insert("distance".into(), pin["distance"].clone());
                }
                Some(pin) if scene.scan_state == "scanned" => {
                    row!().insert("status".into(), json!("already_scanned"));
                    row!().insert("resource".into(), json!(scene.resource));
                    row!().insert("distance".into(), pin["distance"].clone());
                    // Read off the selected rock's marker icon, whatever the light on the rock:
                    // live, Water rocks in a dark patch showed no tint to find, and were never mined.
                    if o.stop_when.as_ref().is_some_and(|stop| stop(row!())) {
                        result.insert("state".into(), json!("recorded"));
                        result.insert("reason".into(), json!("wanted_rock_scanned"));
                        break;
                    }
                }
                Some(pin) => {
                    row!().insert("status".into(), json!("scanning"));
                    row!().insert("distance".into(), pin["distance"].clone());
                    publish("scanning", &progress, &rows);
                    // Z whatever the energy reads (the user: press it, see if the result is
                    // there, else press it again); scanned_at is the latest press.
                    let press_z = |progress: &mut Map<String, Value>, row: &mut Map<String, Value>| -> Result<f64, Halt> {
                        run.shared().request_at = Some(monotonic());
                        let (down, up) = backend.press_key("Z", &context("verified_visible_asteroid"))
                            .map_err(|e| Halt::Error(e.message().to_string()))?;
                        count(progress, "scan_inputs_sent");
                        count(row, "z");
                        delivered(&[down, up], monotonic() + DELIVERY_SECONDS)
                    };
                    let mut scanned_at = press_z(&mut progress, row!())?;
                    row!().insert("status".into(), json!("scan_sent_result_unverified"));
                    let distance = number(pin, "distance");
                    let watched = o.confirm || o.colour_within.is_some_and(|w| distance <= w);
                    let deadline = monotonic() + if watched { o.z_again * o.z_presses as f64 + 1.0 } else { 0.0 };
                    let mut again_at = monotonic() + o.z_again;
                    while monotonic() < deadline {
                        if monotonic() >= again_at && row!()["z"].as_i64().unwrap() < o.z_presses {
                            scanned_at = press_z(&mut progress, row!())?;
                            again_at = monotonic() + o.z_again;
                        }
                        (snapshot, scene) = run.next_image(deadline + 2.0, &end_reason)?;
                        let reading = target_reading(Some(&snapshot), monotonic(), true, true, true);
                        let Some(reading) = reading.ok().filter(|_| run.candidate_matches(&scene, true)) else {
                            // Scan animations can temporarily occlude the label.
                            // No further input is requested while it is unreadable.
                            continue;
                        };
                        if !same_target(Some(pin), Some(&reading)) {
                            return Err(halt("selected_scan_target_changed"));
                        }
                        if snapshot.acquired_at > scanned_at && scene.scan_state == "scanned" {
                            row!().insert("status".into(), json!("scan_color_observed"));
                            row!().insert("resource".into(), json!(scene.resource));
                            break;
                        }
                    }
                    if row!()["status"] == json!("scan_color_observed") && o.stop_when.as_ref().is_some_and(|stop| stop(row!())) {
                        result.insert("state".into(), json!("recorded"));
                        result.insert("reason".into(), json!("wanted_rock_scanned"));
                        break;
                    }
                }
            }
            publish("selecting", &progress, &rows);
            (snapshot, scene) = run.next_image(monotonic() + 3.0, &end_reason)?;
        }
        if result["reason"] == json!("not_started") {
            let reason = if monotonic() >= overall { "pass_time_limit_reached" }
                else if attempted.len().saturating_sub(skipped) >= 32 { "candidate_limit_reached" } else { "visible_pass_complete" };
            result.insert("state".into(), json!("recorded"));
            result.insert("reason".into(), json!(reason));
        }
        Ok(())
    })();
    if let Err(exc) = body {
        let text = exc.text();
        error = Some(text.clone());
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!(text));
        result.insert("cancel_requested".into(), json!(cancel_path.as_deref().is_some_and(Path::exists)));
    }
    publish("cleanup", &progress, &rows);
    match parts.dispatcher.clone() {
        Some(dispatcher) => match dispatcher.stop(2.0) {
            Ok(stopped) => {
                shutdown.insert("dispatcher".into(), json!(stopped));
                result.insert("deliveries".into(), plain_deliveries(&dispatcher.deliveries()));
                if let Some(failure) = dispatcher.error() {
                    error.get_or_insert(failure);
                }
            }
            Err(exc) => {
                shutdown.insert("dispatcher".into(), json!(false));
                error.get_or_insert(exc.message);
            }
        },
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    let recognition = match &parts.worker {
        None => true,
        Some(worker) => {
            let mut worker = lock(worker);
            worker.stop();
            worker.join(2.0).unwrap_or_else(|exc| {
                error.get_or_insert(exc);
                false
            })
        }
    };
    shutdown.insert("recognition".into(), json!(recognition));
    shutdown.insert("source".into(), json!(recognition));
    if let Some(source) = &parts.source && recognition
        && let Err(exc) = lock(source).close() {
        shutdown.insert("source".into(), json!(false));
        error.get_or_insert(exc);
    }
    parts.cancel_backend("visible_scan_finished", &mut shutdown);
    drop(pass);
    result.insert("visible_scan".into(), progress_value(&progress, &rows));
    let mut report = diagnostic.close(&shutdown, &Value::Object(result.clone()), error.as_deref(), 2.0).map_err(Exception::runtime)?;
    let complete = report["complete_diagnostics"].as_bool() == Some(true);
    if !shutdown.values().all(|v| v == &json!(true)) || !complete {
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("cleanup_or_diagnostics_incomplete"));
    }
    report["result"] = Value::Object(result.clone());
    write_json(&diagnostic.directory.join("report.json"), &report).map_err(Exception::runtime)?;
    write_json(&diagnostic.directory.join("visible-scan.json"), &Value::Object(result.clone())).map_err(Exception::runtime)?;
    result.insert("shutdown".into(), Value::Object(shutdown));
    result.insert("complete_diagnostics".into(), json!(complete));
    Ok(result)
}
