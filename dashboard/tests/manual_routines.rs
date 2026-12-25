//! manual_routines: test_stationary_scan's PinnedRecognizer case, test_e2e_wingman's
//! stop_movement and close_map at the runner, and the session gate, routes and stop record of
//! GuardedManualRoutines on fake input.

#[path = "support/fake_dispatcher.rs"]
mod fake_dispatcher;
#[path = "support/scripted_keys.rs"]
mod scripted_keys;
#[path = "support/snapshots.rs"]
mod snapshots;

use bsgo::diagnostics::FrameSource;
use bsgo::input::RecordingInputBackend;
use bsgo::manual_assist::{Reading, RunArgs, Runner, SnapshotProvider, target_reading};
use bsgo::manual_routines::*;
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::recognition::{RecognitionResult, Recognizer, Sample, Source};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use fake_dispatcher::FakeDispatcher;
use image::RgbImage;
use scripted_keys::KeyDispatcher;
use serde_json::{Map, Value, json};
use snapshots::{PROFILE, Shot};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Scratch {
    let path = std::env::temp_dir().join(format!("bsgo-routines-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    Scratch(path)
}

/// test_stationary_scan.scan_snapshot: speed and hull unreadable, the scanner's evidence instead.
fn scan_snapshot(hull_evidence: i64) -> Snapshot {
    let mut row = Shot::default().snapshot();
    let at = row.acquired_at;
    for name in ["speed", "hull_current", "hull_max"] {
        row.fields.insert(name.into(), FieldValue { value: Value::Null, observed_at: at, valid: false,
                                                     reason: Some("translucent_native_text".into()) });
    }
    row.fields.insert("stationary_scan_evidence".into(), FieldValue::new(json!({
        "profile": "native-stationary-scanner-v1", "input_scope": "scanner_only", "frame_size": [2560, 1440],
        "stationary_verified": true, "full_hull_verified": true, "speed": 0.0, "hull_current": hull_evidence, "hull_max": 5005}), at).unwrap());
    row.frame_size = (2560, 1440);
    row
}

fn native_frame(row: &Snapshot) -> NativeFrame {
    let (pid, hwnd) = row.window_id.split_once(':').unwrap();
    let geometry = WindowGeometry::new(hwnd.parse().unwrap(), pid.parse().unwrap(), "fixture", (2560, 1440), (0, 0));
    NativeFrame::new(1, 1, &row.layout, row.acquired_at, 2560, 1440, vec![0u8; 2560 * 1440 * 3], geometry).unwrap()
}

fn returning(row: &Snapshot) -> Recognizer<NativeFrame> {
    let (frame_size, fields) = (row.frame_size, row.fields.clone());
    Box::new(move |_sample: &NativeFrame| Ok(RecognitionResult { frame_size, fields: fields.clone(), healthy: true, reason: None }))
}

#[test]
fn scan_executor_rechecks_independent_hull_without_promoting_fields() {
    let row = scan_snapshot(5005);
    let pin = target_reading(Some(&row), row.acquired_at, true, true, true).unwrap();
    let frame = native_frame(&row);
    let observed = PinnedRecognizer::new(returning(&row), pin.clone(), None, true).recognize(&frame).unwrap();
    assert!(observed.healthy);
    assert_eq!(observed.reason, None);
    assert!(!observed.fields["hull_current"].valid);
    assert!(observed.fields["stationary_scan_evidence"].valid);
    let strict = PinnedRecognizer::new(returning(&row), pin.clone(), None, false).recognize(&frame).unwrap();
    assert_eq!(strict.reason.as_deref(), Some("pinned_target_field_unknown:hull_current"));
    let damaged_row = scan_snapshot(4000);
    let damaged = PinnedRecognizer::new(returning(&damaged_row), pin, None, true).recognize(&frame).unwrap();
    assert!(damaged.reason.is_some());
    assert!(!damaged.fields["stationary_scan_evidence"].valid);
}

/// A full-hull stopped selected asteroid read on a 2560 x 1440 frame of window "42:17".
fn stopped(distance: i64) -> Snapshot {
    let mut row = Shot { distance: json!(distance), at: Some(100.0), ..Shot::default() }.snapshot();
    row.frame_size = (2560, 1440);
    row
}

fn pin_of(row: &Snapshot) -> Reading {
    target_reading(Some(row), row.acquired_at, true, true, false).unwrap()
}

#[test]
fn a_changed_window_target_or_hull_withdraws_every_field_but_speed() {
    let row = stopped(1000);
    let pin = pin_of(&row);
    let frame = native_frame(&row);
    let mut moved = row.clone();
    moved.frame_size = (3840, 2160);
    let other = PinnedRecognizer::new(returning(&moved), pin.clone(), None, false).recognize(&frame).unwrap();
    assert_eq!((other.healthy, other.reason.as_deref()), (false, Some("pinned_capture_geometry_changed")));
    assert!(other.fields.values().all(|f| !f.valid));
    for (name, value) in [("target_identity", json!("asteroid:hp:4100")), ("target_max_hp", json!(4100)), ("hull_current", json!(5000)),
                          ("target_portrait", json!(vec![9; 144])), ("target_portrait", json!(vec![3; 143]))] {
        let mut changed = row.clone();
        changed.fields.insert(name.into(), FieldValue::new(value.clone(), row.acquired_at).unwrap());
        let read = PinnedRecognizer::new(returning(&changed), pin.clone(), None, false).recognize(&frame).unwrap();
        assert_eq!(read.reason.as_deref(), Some("pinned_target_or_full_hull_changed"), "{name} {value}");
        assert!(read.healthy, "{name}");
        assert!(read.fields["speed"].valid, "speed stays readable: {name}");
        assert!(!read.fields["distance"].valid, "{name}");
    }
    // An int and a float of the same value are the same, as in Python.
    let mut same = row.clone();
    same.fields.insert("target_max_hp".into(), FieldValue::new(json!(3900.0), row.acquired_at).unwrap());
    assert_eq!(PinnedRecognizer::new(returning(&same), pin, None, false).recognize(&frame).unwrap().reason, None);
}

#[test]
fn a_new_leg_must_start_within_5_m_of_the_stopped_range_for_its_first_two_images() {
    let row = stopped(1000);
    let pin = pin_of(&row);
    let frame = native_frame(&row);
    let far = stopped(1006);
    let mut pinned = PinnedRecognizer::new(returning(&far), pin.clone(), Some(1000.0), false);
    for image in 0..3 {
        let read = pinned.recognize(&frame).unwrap();
        let expected = (image < 2).then_some("new_leg_stopped_range_not_continuous");
        assert_eq!(read.reason.as_deref(), expected, "image {image}");
    }
    let near = stopped(1005);
    assert_eq!(PinnedRecognizer::new(returning(&near), pin, Some(1000.0), false).recognize(&frame).unwrap().reason, None);
}

/// One frame as the routines' sources give it.
struct Still {
    sequence: u64,
    at: f64,
    image: RgbImage,
    values: Map<String, Value>,
}

impl Sample for Still {
    fn layout(&self) -> &str {
        PROFILE
    }
    fn acquired_at(&self) -> f64 {
        self.at
    }
    fn session_epoch(&self) -> u64 {
        1
    }
    fn acquisition_sequence(&self) -> u64 {
        self.sequence
    }
    fn window_id(&self) -> String {
        "42:17".into()
    }
    fn image(&self) -> Result<RgbImage, String> {
        Ok(self.image.clone())
    }
    fn diagnostic_source(&self) -> FrameSource {
        FrameSource::Native { width: 4, height: 3, rgb: Arc::from(vec![0; 36]) }
    }
}

type Picture = Arc<dyn Fn() -> RgbImage + Send + Sync>;

struct StillSource {
    picture: Picture,
    values: Map<String, Value>,
    sequence: u64,
    interval: f64,
}

impl Source for StillSource {
    type Item = Still;
    fn next_sample(&mut self, stop: &Event) -> Result<Option<Still>, String> {
        if self.sequence > 0 && stop.wait(Some(self.interval.min(0.05))) {
            return Ok(None);
        }
        self.sequence += 1;
        Ok(Some(Still { sequence: self.sequence, at: bsgo::clock::monotonic(), image: (self.picture)(), values: self.values.clone() }))
    }
}

fn recognize(sample: &Still) -> Result<RecognitionResult, String> {
    let fields = sample.values.iter().map(|(k, v)| (k.clone(), FieldValue::new(v.clone(), sample.at).unwrap())).collect();
    Ok(RecognitionResult { frame_size: (2560, 1440), fields, healthy: true, reason: None })
}

fn routines(factory: DispatcherFactory, picture: Picture, values: Map<String, Value>) -> GuardedManualRoutines<StillSource> {
    let mut options = RoutinesOptions::new(factory, PROFILE, "42:17", (2560, 1440));
    options.scope = "synthetic".into();
    options.source_factory = Some(Arc::new(move |interval| Ok(StillSource { picture: picture.clone(), values: values.clone(),
                                                                            sequence: 0, interval })));
    options.recognizer_factory = Some(Arc::new(|| Ok(Box::new(recognize) as Recognizer<Still>)));
    GuardedManualRoutines::new(options).unwrap()
}

fn blank() -> Picture {
    Arc::new(|| RgbImage::new(4, 3))
}

fn stopped_values(distance: i64) -> Map<String, Value> {
    let row = stopped(distance);
    row.fields.iter().map(|(k, f)| (k.clone(), f.value.clone())).collect()
}

struct Session {
    args: RunArgs,
    outcomes: Arc<Mutex<Vec<String>>>,
    progress: Arc<Mutex<Vec<PathBuf>>>,
    stop: Arc<AtomicBool>,
}

fn session(directory: &Path, target: Option<Reading>, assessment: Value) -> Session {
    let (outcomes, progress, stop) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
    let (seen, went, stopped) = (outcomes.clone(), progress.clone(), stop.clone());
    let args = RunArgs { output: directory.join("run"), cancel_file: directory.join("cancel"), expected_target: target, assessment,
        on_progress: Arc::new(move |path: &Path| went.lock().unwrap().push(path.to_path_buf())),
        on_delivery: Arc::new(move |record: &bsgo::input::ActionRecord, outcome: &str| {
            seen.lock().unwrap().push(format!("{} {} {outcome}", record.kind, record.key.clone().unwrap_or_default()))
        }),
        may_deliver: Arc::new(move || !stopped.load(Ordering::SeqCst)) };
    Session { args, outcomes, progress, stop }
}

fn stop_json(directory: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(directory.join("run").join("stop.json")).unwrap()).unwrap()
}

fn key_dispatchers() -> (DispatcherFactory, Arc<Mutex<Vec<Arc<KeyDispatcher>>>>) {
    let made: Arc<Mutex<Vec<Arc<KeyDispatcher>>>> = Arc::default();
    let kept = made.clone();
    let factory: DispatcherFactory = Arc::new(move |backend: Arc<RecordingInputBackend>, _journal| {
        let dispatcher = KeyDispatcher::new(backend);
        kept.lock().unwrap().push(dispatcher.clone());
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    (factory, made)
}

#[test]
fn stop_movement_sends_one_page_down() {
    let (factory, made) = key_dispatchers();
    let runner = routines(factory, blank(), Map::new());
    assert!(runner.has("stop_movement"));
    let reply = runner.stop_movement().unwrap();
    assert_eq!(reply, json!({"accepted": true, "reason": "stop_movement_sent"}));
    assert_eq!(made.lock().unwrap()[0].keys(), ["PageDown"]);
}

#[test]
fn stop_movement_reports_a_refused_key() {
    let factory: DispatcherFactory = Arc::new(|backend, _| Ok(FakeDispatcher::with(backend, true, None) as Arc<dyn Dispatcher>));
    let reply = routines(factory, blank(), Map::new()).stop_movement().unwrap();
    assert_eq!(reply, json!({"accepted": false, "reason": "stop_movement_key_not_delivered"}));
}

#[test]
fn close_map_presses_n_only_while_the_galaxy_map_shows() {
    // Live: Auto-mine's closing N was refused under the map, and with the HUD hidden no routine
    // could start; the map is closed from Wingman instead.
    let galaxy = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/galaxy_map/map-open-4k.png");
    let flight = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/galaxy_map/flight-hatir-2560.png");
    let (factory, made) = key_dispatchers();
    let pressed = made.clone();
    let presses = move || pressed.lock().unwrap().iter().flat_map(|d| d.keys()).collect::<Vec<String>>();
    let shown = presses.clone();
    let picture: Picture = Arc::new(move || if shown().is_empty() { galaxy.clone() } else { flight.clone() });
    let runner = routines(factory, picture, Map::new());
    assert!(runner.has("close_map"));
    let reply = runner.close_map_with(0.0).unwrap();
    assert_eq!(reply, json!({"accepted": true, "reason": "map_closed", "key": "N"}));
    assert_eq!(presses(), ["N"]);
    let reply = runner.close_map_with(0.0).unwrap();
    assert_eq!(reply, json!({"accepted": true, "reason": "map_not_open"}));
    assert_eq!(presses(), ["N"], "no map, no key: N would open it");
}

#[test]
fn visible_scans_need_a_16_by_9_client_of_at_least_2560_and_five_second_checks() {
    let (factory, _) = key_dispatchers();
    let runner = routines(factory.clone(), blank(), Map::new());
    assert!(runner.supports("visible_scan"));
    assert!(!runner.supports("find_rocks"));
    let mut small = RoutinesOptions::<StillSource>::new(factory.clone(), PROFILE, "42:17", (1920, 1200));
    small.scope = "synthetic".into();
    assert!(!GuardedManualRoutines::new(small).unwrap().supports("visible_scan"), "not 16:9");
    for (scope, seconds) in [("live", 5.0), ("native", 4.0)] {
        let mut options = RoutinesOptions::<StillSource>::new(factory.clone(), PROFILE, "42:17", (2560, 1440));
        (options.scope, options.sample_seconds) = (scope.into(), seconds);
        let refused = GuardedManualRoutines::new(options).err().unwrap();
        assert_eq!(refused.described(), "ValueError: guarded_manual_approach_requires_five_second_checks");
    }
}

#[test]
fn routes_without_their_preconditions_are_blocked_without_input() {
    let directory = scratch();
    let (factory, made) = key_dispatchers();
    let runner = routines(factory, blank(), Map::new());
    let blocked = runner.run("find_rocks", session(&directory.0, None, json!({})).args).unwrap();
    assert_eq!((&blocked["state"], &blocked["reason"]), (&json!("blocked"), &json!("nearby_target_discovery_not_available")));
    assert_eq!(stop_json(&directory.0)["cause"], "nearby_target_discovery_not_available");
    // Far from the rock, no assessed flight point: no approach.
    let target = pin_of(&stopped(1200));
    let blocked = runner.run("approach_current_target", session(&directory.0, Some(target), json!({"flight_point": true})).args).unwrap();
    assert_eq!(blocked["reason"], "assessed_reduced_speed_wheel_point_required");
    let refused = runner.run("scan_selected", session(&directory.0, None, json!({})).args).unwrap_err();
    assert_eq!(refused.described(), "TypeError: 'NoneType' object is not subscriptable");
    assert!(made.lock().unwrap().is_empty());
}

#[test]
fn a_rock_already_within_800_m_is_verified_on_two_fresh_stopped_images_without_input() {
    let directory = scratch();
    let (factory, made) = key_dispatchers();
    let runner = routines(factory, blank(), stopped_values(700));
    let target = pin_of(&stopped(700));
    let s = session(&directory.0, Some(target), json!({}));
    let result = runner.run("approach_current_target", s.args).unwrap();
    assert_eq!((&result["state"], &result["reason"]), (&json!("recorded"), &json!("already_in_range")), "{result}");
    assert_eq!((&result["final_stop_observed"], &result["final_stop_distance"]), (&json!(true), &json!(700)));
    assert_eq!(result["stopped_images"].as_array().unwrap().len(), 2);
    assert_eq!(result["input_requests"], json!([]));
    assert!(result["shutdown"].as_object().unwrap().values().all(|v| v == &json!(true)), "{result}");
    assert!(made.lock().unwrap().is_empty(), "no input object exists");
    assert_eq!(s.progress.lock().unwrap()[0].file_name().unwrap(), "run-stopped-verification");
}

#[test]
fn a_stopped_session_blocks_the_verification_before_any_image() {
    let directory = scratch();
    let (factory, _) = key_dispatchers();
    let runner = routines(factory, blank(), stopped_values(700));
    let s = session(&directory.0, Some(pin_of(&stopped(700))), json!({}));
    s.stop.store(true, Ordering::SeqCst);
    let result = runner.run("approach_current_target", s.args).unwrap();
    assert_eq!(result["reason"], "canceled_before_stopped_verification");
    assert_eq!(result["state"], "blocked");
}

/// The player's selected rock while flying, readable at any speed.
fn flying_provider(identity: &'static str) -> SnapshotProvider {
    Arc::new(move || Ok(Some(Arc::new(Shot { speed: json!(180), hull: json!(4000), identity: identity.into(), distance: json!(2500),
                                             sequence: (bsgo::clock::monotonic() * 1000.0) as u64, ..Shot::default() }.snapshot()))))
}

fn flying_routines(factory: DispatcherFactory, identity: &'static str) -> GuardedManualRoutines<StillSource> {
    let mut options = RoutinesOptions::new(factory, PROFILE, "42:17", (2560, 1440));
    options.scope = "synthetic".into();
    options.snapshot_provider = Some(flying_provider(identity));
    GuardedManualRoutines::new(options).unwrap()
}

fn flying_pin() -> Reading {
    let shot = flying_provider("asteroid:hp:3900")().unwrap().unwrap();
    target_reading(Some(&shot), shot.acquired_at, false, false, true).unwrap()
}

#[test]
fn the_session_gate_reports_each_delivery_and_a_stopped_session_sends_nothing() {
    let directory = scratch();
    let (factory, made) = key_dispatchers();
    let runner = flying_routines(factory.clone(), "asteroid:hp:3900");
    let s = session(&directory.0, Some(flying_pin()), json!({}));
    let mut args = s.args;
    args.output = directory.0.join("run");
    let result = runner.run("scan_flying", args).unwrap();
    assert_eq!((&result["routine"], &result["manual_assist"]), (&json!("scan_flying"), &json!(true)));
    assert_eq!(result["scan_inputs_sent"], 1, "{result}");
    assert_eq!(made.lock().unwrap()[0].keys(), ["Z"]);
    assert_eq!(*s.outcomes.lock().unwrap(), ["key_down Z injected", "key_up Z injected"], "the down and the up reach the session, with their records");
    assert_eq!(stop_json(&directory.0)["reason"], "scan_sent_result_unverified");

    let stopped_dir = scratch();
    let (factory, made) = key_dispatchers();
    let runner = flying_routines(factory, "asteroid:hp:3900");
    let s = session(&stopped_dir.0, Some(flying_pin()), json!({}));
    s.stop.store(true, Ordering::SeqCst);
    let result = runner.run("scan_flying", s.args).unwrap();
    assert_eq!(made.lock().unwrap()[0].keys(), Vec::<String>::new(), "the session gate refused the Z");
    assert_eq!(result["state"], "blocked");
    assert_eq!(result["reason"], "RuntimeError: scan_not_delivered: skipped_dependency");
    assert_eq!(*s.outcomes.lock().unwrap(), ["key_down Z skipped_dependency", "key_up Z skipped_dependency"]);
}

#[test]
fn a_stopped_session_gate_still_passes_a_cleanup_stop_and_an_open_move() {
    let directory = scratch();
    let (factory, made) = key_dispatchers();
    let runner = routines(factory, blank(), Map::new());
    let s = session(&directory.0, None, json!({}));
    s.stop.store(true, Ordering::SeqCst);
    let moving = Arc::new(AtomicBool::new(false));
    let gated = runner.gated(&s.args, vec![moving.clone()]);
    let backend = Arc::new(RecordingInputBackend::new(bsgo::input::BackendOptions::default()).unwrap());
    let dispatcher = gated(backend.clone(), None).unwrap();
    dispatcher.start().unwrap();
    let send = |key: &str, cleanup: bool| {
        let before = dispatcher.deliveries().len();
        if cleanup {
            backend.request_cleanup_stop(key, "test_cleanup", None, None).unwrap();
        } else {
            backend.press_key(key, &bsgo::input::Context::default()).unwrap();
        }
        let deadline = bsgo::clock::monotonic() + 2.0;
        while dispatcher.deliveries().len() < before + 2 && bsgo::clock::monotonic() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    send("PageUp", false); // refused: the session is stopped
    moving.store(true, Ordering::SeqCst);
    send("PageDown", false); // a move under way may still end
    moving.store(false, Ordering::SeqCst);
    send("PageDown", true); // a reserved cleanup stop always goes
    dispatcher.stop(2.0).unwrap();
    assert_eq!(made.lock().unwrap()[0].keys(), ["PageDown", "PageDown"]);
    assert_eq!(*s.outcomes.lock().unwrap(), ["key_down PageUp skipped_dependency", "key_up PageUp skipped_dependency",
        "key_down PageDown injected", "key_up PageDown injected", "key_down PageDown injected", "key_up PageDown injected"]);
}

#[test]
fn a_stop_file_names_who_stopped_the_run() {
    let directory = scratch();
    let (factory, _) = key_dispatchers();
    let runner = flying_routines(factory, "asteroid:hp:4100");
    let s = session(&directory.0, Some(flying_pin()), json!({}));
    std::fs::write(&s.args.cancel_file, "explicit stop: stop everything (F8)\n").unwrap();
    let _ = runner.run("scan_flying", s.args).unwrap();
    let stop = stop_json(&directory.0);
    assert_eq!(stop["stopped_by"], "explicit stop: stop everything (F8)");
    let (kind, cause) = bsgo::event_log::classify(Some("explicit stop: stop everything (F8)"), None);
    assert_eq!((&stop["stop"], &stop["cause"]), (&json!(kind), &json!(cause)));
}


fn pass_outcome(points: &[(i64, i64)], scans: i64) -> serde_json::Map<String, serde_json::Value> {
    let rows: Vec<serde_json::Value> = points.iter().map(|(x, y)| serde_json::json!({"point": [x, y]})).collect();
    serde_json::json!({"visible_scan": {"rows": rows, "scan_inputs_sent": scans}}).as_object().unwrap().clone()
}

#[test]
fn blind_scan_passes_leave_every_point_clicked_in_the_view_until_a_pass_sends_no_z() {
    let mut clicked = std::collections::VecDeque::new();
    for pass in 0..5 {
        remember_clicks(&mut clicked, &pass_outcome(&[(100 + pass, 200), (-5, 2160)], 2), true);
    }
    let points: Vec<(i64, i64)> = clicked.iter().flatten().copied().collect();
    assert_eq!(points.len(), 10, "five blind passes in one view: all ten clicked points are left alone");
    assert!(points.contains(&(100, 200)), "the first pass's point is still skipped after five passes");
    remember_clicks(&mut clicked, &pass_outcome(&[], 0), true);
    assert!(clicked.is_empty(), "a pass with no Z means the run turns or moves: the new view starts clean");
}

#[test]
fn verified_scan_passes_leave_only_the_last_three_passes_points() {
    let mut clicked = std::collections::VecDeque::new();
    for pass in 0..5 {
        remember_clicks(&mut clicked, &pass_outcome(&[(pass, pass)], 0), false);
    }
    let points: Vec<(i64, i64)> = clicked.iter().flatten().copied().collect();
    assert_eq!(points, vec![(2, 2), (3, 3), (4, 4)], "a verified miss may be retried once SKIP_PASSES passes went by");
}
