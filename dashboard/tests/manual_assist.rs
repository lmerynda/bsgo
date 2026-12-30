//! The Manual controller with fake runners, as the Python tests drive it: test_manual_scan_toggle
//! (every case), the controller cases of test_stationary_scan, test_visible_scan, test_field_scan
//! and test_npc_fight, and controller-level versions of the test_cockpit_contract and
//! test_e2e_wingman flows (their HTTP and CLI layers are not ported yet).

use bsgo::escalate::Escalation;
use bsgo::event_log;
use bsgo::exception::Exception;
use bsgo::manual_assist::{ManualAssistController, Options, RunArgs, Runner, target_reading};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use bsgo::tracking::SelectionTrack;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The event log is process-wide: one test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-manual-assist-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PROFILE: &str = "largehud-20261003";

fn monotonic() -> f64 {
    bsgo::clock::monotonic()
}

#[derive(Clone)]
struct Scene {
    sequence: u64,
    distance: i64,
    speed: i64,
    identity: &'static str,
    at: Option<f64>,
    track: i64,
    hull: i64,
}

impl Default for Scene {
    fn default() -> Self {
        Scene { sequence: 1, distance: 1000, speed: 0, identity: "asteroid:hp:3900", at: None, track: 1, hull: 5005 }
    }
}

/// support.snapshot
fn snapshot(scene: Scene) -> Snapshot {
    let at = scene.at.unwrap_or_else(monotonic);
    let values = [("speed", json!(scene.speed)), ("distance", json!(scene.distance)), ("asteroid_selected", json!(true)),
        ("target_identity", json!(scene.identity)), ("target_portrait", json!(vec![3; 144])), ("target_max_hp", json!(3900)),
        ("hull_current", json!(scene.hull)), ("hull_max", json!(5005)), ("view_revision", json!(1)),
        ("selection_track_id", json!(scene.track))];
    let fields: IndexMap<String, FieldValue> = values.into_iter().map(|(k, v)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
    let mut row = Snapshot::new(scene.sequence, 1, scene.sequence, at, at, PROFILE, (4, 3), fields);
    row.window_id = "42:17".into();
    row
}

fn with_field(row: &Snapshot, name: &str, field: FieldValue) -> Snapshot {
    let mut row = row.clone();
    row.fields.insert(name.into(), field);
    row
}

fn drained(stop: bool) -> Value {
    json!({"state": "blocked", "reason": "fixture_finished", "final_stop_observed": stop,
           "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true}})
}

fn request(controller: &ManualAssistController) -> Value {
    let token = controller.actions_snapshot()["assessment_context"]["token"].clone();
    json!({"assessment_token": token, "supervisor_assessment": {"clear_corridor": true, "aligned_heading": true,
           "safe_stopped_scene": true, "flight_point": true}})
}

fn wait_for(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("condition not observed");
}

type RunFn = dyn Fn(&str, RunArgs) -> Result<Value, Exception> + Send + Sync;

struct FnRunner {
    run: Box<RunFn>,
    supports: Vec<&'static str>,
}

impl Runner for FnRunner {
    fn run(&self, name: &str, args: RunArgs) -> Result<Value, Exception> {
        (self.run)(name, args)
    }
    fn supports(&self, name: &str) -> bool {
        self.supports.contains(&name)
    }
}

fn runner(run: impl Fn(&str, RunArgs) -> Result<Value, Exception> + Send + Sync + 'static) -> Arc<dyn Runner> {
    Arc::new(FnRunner { run: Box::new(run), supports: vec![] })
}

fn runner_supporting(supports: Vec<&'static str>, run: impl Fn(&str, RunArgs) -> Result<Value, Exception> + Send + Sync + 'static)
    -> Arc<dyn Runner> {
    Arc::new(FnRunner { run: Box::new(run), supports })
}

type Calls = Arc<Mutex<Vec<String>>>;

fn calls() -> Calls {
    Arc::new(Mutex::new(Vec::new()))
}

fn called(calls: &Calls) -> Vec<String> {
    calls.lock().unwrap().clone()
}

type Current = Arc<Mutex<Snapshot>>;

fn current(row: Snapshot) -> Current {
    Arc::new(Mutex::new(row))
}

fn provider(current: &Current) -> bsgo::manual_assist::SnapshotProvider {
    let current = current.clone();
    Arc::new(move || Ok(Some(Arc::new(current.lock().unwrap().clone()))))
}

/// test_manual_scan_toggle.track
fn track(current: &Snapshot) -> Option<SelectionTrack> {
    let fields = &current.fields;
    Some(SelectionTrack { track_id: fields["selection_track_id"].value.as_u64().unwrap(), context: current.context(),
        established_at: current.acquired_at, last_evidence_at: current.acquired_at,
        signature: fields["target_identity"].value.as_str().unwrap_or_default().into(),
        portrait: fields["target_portrait"].value.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect(),
        selection_revision: None, continuity: "confirmed".into(), reason: "continuous_evidence".into() })
}

fn controller(directory: &Path, current: &Current, runner: Arc<dyn Runner>) -> Arc<ManualAssistController> {
    let mut options = Options::new(provider(current));
    options.runner = Some(runner);
    options.selection_track_provider = Some(Arc::new(|row: &Snapshot| Ok(track(row))));
    ManualAssistController::new(directory, options).unwrap()
}

fn start(controller: &Arc<ManualAssistController>, name: &str, body: &Value) -> Value {
    controller.start_action(name, Some(body)).unwrap()
}

fn stop(controller: &Arc<ManualAssistController>, name: &str) -> Value {
    controller.stop_action(name, true, Some("panel switch"), None)
}

fn routine(controller: &ManualAssistController, name: &str) -> Value {
    controller.actions_snapshot()["routines"][name].clone()
}

fn owner(controller: &ManualAssistController) -> Value {
    controller.actions_snapshot()["ownership"]["owner"].clone()
}

fn inject(args: &RunArgs) {
    let backend = bsgo::input::RecordingInputBackend::new(bsgo::input::BackendOptions::default()).unwrap();
    let (down, _) = backend.press_key("Z", &bsgo::input::Context::default()).unwrap();
    (args.on_delivery)(&down, "injected");
}

#[test]
fn watch_stopped_scene_without_target_then_scan_new_selection_once() {
    let _serial = serial();
    let scratch = Scratch::new();
    let row = snapshot(Scene::default());
    let at = row.acquired_at;
    let row = with_field(&with_field(&row, "asteroid_selected", FieldValue::new(json!(false), at).unwrap()),
                         "target_identity", FieldValue::invalid(at, Some("no_target")).unwrap());
    let scene = current(row);
    let log = calls();
    let seen = log.clone();
    let controller = controller(&scratch.0, &scene, runner(move |name, args| {
        seen.lock().unwrap().push(name.into());
        inject(&args);
        Ok(drained(true))
    }));
    let state = controller.actions_snapshot();
    assert_eq!(state["routines"]["auto_scan_selected"]["ready"], json!(true));
    assert_eq!(state["routines"]["scan_selected"]["ready"], json!(false));
    assert_eq!(state["routines"]["approach_current_target"]["ready"], json!(false));
    assert_eq!(state["assessment_context"]["scan_scope"], json!("stopped_scene"));
    let body = request(&controller);
    assert_eq!(start(&controller, "scan_selected", &body)["accepted"], json!(false));
    assert_eq!(start(&controller, "auto_scan_selected", &body)["accepted"], json!(true));
    wait_for(|| routine(&controller, "auto_scan_selected")["waiting_for"] == json!("observed_selected_target_loss"));
    assert!(called(&log).is_empty());
    *scene.lock().unwrap() = snapshot(Scene { sequence: 2, ..Scene::default() });
    wait_for(|| !controller.actions_snapshot()["selected_scan_toggle"]["last_result"].is_null());
    let state = controller.actions_snapshot();
    assert_eq!(called(&log), ["scan_flying"]);
    assert_eq!(state["selected_scan_toggle"]["attempts"], json!(1));
    assert_eq!(state["selected_scan_toggle"]["delivered"], json!(1));
    *scene.lock().unwrap() = snapshot(Scene { sequence: 3, ..Scene::default() });
    wait_for(|| routine(&controller, "auto_scan_selected")["waiting_for"] == json!("selected_track_already_attempted_or_image_scanned"));
    assert_eq!(called(&log), ["scan_flying"]);
    assert!(controller.close(2.0, None));
}

#[test]
fn target_free_watch_requires_fresh_stopped_half_hull_and_current_scene_token() {
    let _serial = serial();
    for change in ["moving", "injured", "stale", "wrong_image", "unknown_selection", "changed_context"] {
        let scratch = Scratch::new();
        let row = snapshot(Scene::default());
        let at = row.acquired_at;
        let row = with_field(&row, "asteroid_selected", FieldValue::new(json!(false), at).unwrap());
        let scene = current(row.clone());
        let controller = controller(&scratch.0, &scene, runner(|_, _| Ok(drained(true))));
        let body = request(&controller);
        let mut changed = match change {
            "moving" => with_field(&row, "speed", FieldValue::new(json!(1), at).unwrap()),
            "injured" => with_field(&row, "hull_current", FieldValue::new(json!(2400), at).unwrap()), // below half
            "wrong_image" => with_field(&row, "hull_max", FieldValue::new(json!(5005), at - 0.1).unwrap()),
            "unknown_selection" => with_field(&row, "asteroid_selected", FieldValue { value: Value::Null, observed_at: at, valid: false, reason: None }),
            _ => row.clone(),
        };
        if change == "stale" {
            changed.acquired_at = at - 3.0;
        }
        if change == "changed_context" {
            changed.session_epoch = 2;
        }
        *scene.lock().unwrap() = changed;
        assert_eq!(start(&controller, "auto_scan_selected", &body)["accepted"], json!(false), "{change}");
        assert!(owner(&controller).is_null());
        assert!(controller.close(2.0, None));
    }
}

#[test]
fn toggle_reports_input_ownership_only_during_delivered_scan() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let (entered, finish) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (e, f) = (entered.clone(), finish.clone());
    let controller = controller(&scratch.0, &scene, runner(move |_, args| {
        inject(&args);
        e.set();
        f.wait(Some(1.0));
        Ok(drained(true))
    }));
    start(&controller, "auto_scan_selected", &request(&controller));
    assert!(entered.wait(Some(1.0)));
    assert_eq!(controller.actions_snapshot()["selected_scan_toggle"]["native_input_owned"], json!(true));
    finish.set();
    wait_for(|| owner(&controller).is_null());
    assert_eq!(controller.actions_snapshot()["selected_scan_toggle"]["native_input_owned"], json!(false));
    assert!(controller.close(2.0, None));
}

#[test]
fn off_snapshot_clears_current_wait_and_keeps_completed_result() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let controller = controller(&scratch.0, &scene, runner(|_, _| {
        let mut result = drained(true);
        result["state"] = json!("recorded");
        result["reason"] = json!("scan_effect_unverified");
        Ok(result)
    }));
    start(&controller, "auto_scan_selected", &request(&controller));
    wait_for(|| !controller.actions_snapshot()["selected_scan_toggle"]["last_result"].is_null());
    wait_for(|| routine(&controller, "auto_scan_selected")["waiting_for"] == json!("selected_track_already_attempted_or_image_scanned"));
    stop(&controller, "auto_scan_selected");
    wait_for(|| !controller.toggle_thread_alive());
    let state = controller.actions_snapshot();
    let routine = &state["routines"]["auto_scan_selected"];
    assert_eq!(routine["active"], json!(false));
    assert_eq!(routine["phase"], json!("completed"));
    for name in ["waiting_for", "processing", "expected_next_step"] {
        assert!(routine[name].is_null(), "{name}");
    }
    assert_eq!(routine["result"]["probe_evidence"]["reason"], json!("scan_effect_unverified"));
    assert!(!state["selected_scan_toggle"]["last_result"].is_null());
    assert!(controller.close(2.0, None));
}

#[test]
fn driver_failure_survives_owned_scan_cleanup_as_blocked() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let entered = Arc::new(Event::new());
    let count = Arc::new(Mutex::new(0));
    let (e, c) = (entered.clone(), count.clone());
    let mut options = Options::new(provider(&scene));
    options.selection_track_provider = Some(Arc::new(move |row: &Snapshot| {
        *c.lock().unwrap() += 1;
        if *c.lock().unwrap() > 1 {
            e.wait(Some(1.0));
            return Err(Exception::runtime("fixture_track_provider_failure"));
        }
        Ok(track(row))
    }));
    let e = entered.clone();
    options.runner = Some(runner(move |_, args| {
        inject(&args);
        e.set();
        let deadline = Instant::now() + Duration::from_secs(1);
        while (args.may_deliver)() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(drained(true))
    }));
    let controller = ManualAssistController::new(&scratch.0, options).unwrap();
    start(&controller, "auto_scan_selected", &request(&controller));
    wait_for(|| !routine(&controller, "auto_scan_selected")["error"].is_null());
    wait_for(|| owner(&controller).is_null());
    let state = routine(&controller, "auto_scan_selected");
    assert_eq!(state["state"], json!("blocked"));
    assert!(state["error"].as_str().unwrap().contains("fixture_track_provider_failure"));
    assert!(state["result"]["reason"].as_str().unwrap().contains("fixture_track_provider_failure"));
    assert!(controller.close(2.0, None));
}

#[test]
fn persistent_snapshot_failure_stays_unknown_and_cancellation_remains_callable() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let controller = controller(&scratch.0, &scene, runner(|_, _| Ok(drained(true))));
    start(&controller, "auto_scan_selected", &request(&controller));
    controller.set_snapshot_provider(Arc::new(|| Err(Exception::runtime("fixture_snapshot_provider_failure"))));
    wait_for(|| !routine(&controller, "auto_scan_selected")["error"].is_null());
    let state = controller.actions_snapshot();
    assert!(state["current_observation"].is_null());
    assert!(state["assessment_context"].is_null());
    assert!(state["routines"]["approach_current_target"]["reason"].as_str().unwrap().contains("snapshot_provider_failure"));
    assert_eq!(stop(&controller, "auto_scan_selected")["accepted"], json!(true));
    assert!(controller.close(2.0, None));
}

#[test]
fn stop_waits_for_old_provider_and_fences_its_late_decision() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let log = calls();
    let (e, r, seen) = (entered.clone(), release.clone(), log.clone());
    let mut options = Options::new(provider(&scene));
    options.runner = Some(runner(move |name, _| {
        seen.lock().unwrap().push(name.into());
        Ok(drained(true))
    }));
    options.selection_track_provider = Some(Arc::new(move |row: &Snapshot| {
        e.set();
        r.wait(Some(2.0));
        Ok(track(row))
    }));
    let controller = ManualAssistController::new(&scratch.0, options).unwrap();
    start(&controller, "auto_scan_selected", &request(&controller));
    assert!(entered.wait(Some(1.0)));
    stop(&controller, "auto_scan_selected");
    assert_eq!(start(&controller, "auto_scan_selected", &request(&controller))["reason"], json!("selected_scan_toggle_stopping"));
    assert_eq!(routine(&controller, "auto_scan_selected")["ready"], json!(false));
    release.set();
    wait_for(|| !controller.toggle_thread_alive());
    assert!(called(&log).is_empty());
    assert!(controller.close(2.0, None));
}

fn recording(log: &Calls) -> Arc<dyn Runner> {
    let seen = log.clone();
    runner(move |name, _| {
        seen.lock().unwrap().push(name.into());
        Ok(drained(true))
    })
}

#[test]
fn start_needs_a_stop_then_the_aid_scans_while_flying() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene { speed: 5, ..Scene::default() }));
    let log = calls();
    let controller = controller(&scratch.0, &scene, recording(&log));
    // F11 is the player's safe-scene confirmation, given once while stopped.
    assert_eq!(start(&controller, "auto_scan_selected", &json!({}))["reason"], json!("stationary_ship_required"));
    *scene.lock().unwrap() = snapshot(Scene { identity: "asteroid:hp:4100", ..Scene::default() });
    assert_eq!(start(&controller, "auto_scan_selected", &request(&controller))["accepted"], json!(true));
    wait_for(|| called(&log).len() == 1);
    // Then the player flies and selects another asteroid: a moving, scratched ship's selection is scanned once.
    *scene.lock().unwrap() = snapshot(Scene { sequence: 2, speed: 5, hull: 4000, track: 2, ..Scene::default() });
    wait_for(|| called(&log).len() == 2);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(called(&log), ["scan_flying", "scan_flying"]);
    let state = controller.actions_snapshot();
    assert_eq!(state["routines"]["auto_scan_selected"]["active"], json!(true));
    assert_eq!(state["app_control_enabled"], json!(false));
    assert_eq!(start(&controller, "approach_current_target", &json!({}))["accepted"], json!(false));
    assert_eq!(controller.actions_snapshot()["selected_scan_toggle"]["last_result"]["scan_effect_verified"], json!(false));
    assert_eq!(stop(&controller, "auto_scan_selected")["accepted"], json!(true));
    wait_for(|| !controller.toggle_thread_alive());
    assert_eq!(routine(&controller, "auto_scan_selected")["active"], json!(false));
    assert!(controller.close(2.0, None));
}

#[test]
fn same_target_new_track_gap_does_not_repeat_but_observed_change_can() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let log = calls();
    let controller = controller(&scratch.0, &scene, recording(&log));
    start(&controller, "auto_scan_selected", &request(&controller));
    wait_for(|| called(&log).len() == 1);
    *scene.lock().unwrap() = snapshot(Scene { sequence: 2, track: 2, ..Scene::default() });
    wait_for(|| !controller.actions_snapshot()["selected_scan_toggle"]["continuity_blocker"].is_null());
    assert_eq!(called(&log).len(), 1);
    *scene.lock().unwrap() = snapshot(Scene { sequence: 3, track: 3, identity: "asteroid:hp:4100", ..Scene::default() });
    wait_for(|| called(&log).len() == 2);
    stop(&controller, "auto_scan_selected");
    assert!(controller.close(2.0, None));
}

#[test]
fn known_scanned_skips_and_cancel_retains_pending_until_real_cleanup() {
    let _serial = serial();
    let scratch = Scratch::new();
    let first = snapshot(Scene::default());
    let at = first.acquired_at;
    let scene = current(with_field(&first, "selected_marker_scan_state", FieldValue::new(json!("scanned"), at).unwrap()));
    let (entered, finish) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (e, f) = (entered.clone(), finish.clone());
    let controller = controller(&scratch.0, &scene, runner(move |_, args| {
        inject(&args);
        e.set();
        f.wait(Some(2.0));
        Ok(drained(true))
    }));
    start(&controller, "auto_scan_selected", &request(&controller));
    wait_for(|| routine(&controller, "auto_scan_selected")["waiting_for"] == json!("selected_marker_image_known_scanned"));
    assert!(!entered.is_set());
    *scene.lock().unwrap() = snapshot(Scene { sequence: 2, track: 2, identity: "asteroid:hp:4100", ..Scene::default() });
    assert!(entered.wait(Some(1.0)));
    stop(&controller, "auto_scan_selected");
    let state = controller.actions_snapshot();
    assert_eq!(state["ownership"]["state"], json!("stopping"));
    assert!(!state["selected_scan_toggle"]["pending"].is_null());
    assert_eq!(start(&controller, "approach_current_target", &request(&controller))["accepted"], json!(false));
    finish.set();
    wait_for(|| owner(&controller).is_null());
    assert!(controller.actions_snapshot()["selected_scan_toggle"]["pending"].is_null());
    assert!(controller.close(2.0, None));
}

#[test]
fn atomic_toggle_and_approach_compete_without_queue() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let finish = Arc::new(Event::new());
    let f = finish.clone();
    let controller = controller(&scratch.0, &scene, runner(move |_, _| {
        f.wait(Some(1.0));
        Ok(drained(true))
    }));
    let body = request(&controller);
    let threads: Vec<_> = ["auto_scan_selected", "approach_current_target"].into_iter().map(|name| {
        let (controller, body) = (controller.clone(), body.clone());
        std::thread::spawn(move || start(&controller, name, &body))
    }).collect();
    let responses: Vec<Value> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(responses.iter().filter(|r| r["accepted"] == json!(true)).count(), 1);
    let toggle_on = controller.actions_snapshot()["selected_scan_toggle"]["enabled"] == json!(true);
    stop(&controller, if toggle_on { "auto_scan_selected" } else { "approach_current_target" });
    finish.set();
    assert!(controller.close(2.0, None));
}

#[test]
fn completed_execution_references_remain_reviewable() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let directory = scratch.0.clone();
    let controller = controller(&scratch.0, &scene, runner(move |_, args| {
        let path = directory.join("actual-probe");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("status.json"), r#"{"execution": {"last_input_intent": {"sequence": 1},
            "last_input_delivery": {"outcome": "injected"}, "last_confirmed_effect": null}}"#).unwrap();
        (args.on_progress)(&path);
        Ok(drained(true))
    }));
    start(&controller, "scan_selected", &request(&controller));
    wait_for(|| owner(&controller).is_null());
    let state = controller.actions_snapshot();
    assert_eq!(state["last_input_intent"]["sequence"], json!(1));
    assert_eq!(state["last_input_delivery"]["outcome"], json!("injected"));
    assert!(state["last_confirmed_effect"].is_null());
    assert_eq!(state["action_artifacts"]["directory"], json!(scratch.0.join("actual-probe").display().to_string()));
    assert!(controller.close(2.0, None));
}

/// test_stationary_scan.scan_snapshot
fn scan_snapshot(now: Option<f64>) -> Snapshot {
    let mut row = snapshot(Scene { at: now, ..Scene::default() });
    let at = row.acquired_at;
    for name in ["speed", "hull_current", "hull_max"] {
        row.fields.insert(name.into(), FieldValue::invalid(at, Some("translucent_native_text")).unwrap());
    }
    row.fields.insert("stationary_scan_evidence".into(), FieldValue::new(json!({"profile": "native-stationary-scanner-v1",
        "input_scope": "scanner_only", "frame_size": [2560, 1440], "stationary_verified": true, "full_hull_verified": true,
        "speed": 0.0, "hull_current": 5005, "hull_max": 5005}), at).unwrap());
    row.frame_size = (2560, 1440);
    row
}

#[test]
fn scanner_target_ratio_stays_local_to_scanning() {
    let row = scan_snapshot(None);
    let at = row.acquired_at;
    let mut ratio = row.clone();
    for name in ["target_identity", "target_max_hp"] {
        ratio.fields.insert(name.into(), FieldValue::invalid(at, Some("translucent_target_ratio")).unwrap());
    }
    let mut evidence = row.fields["stationary_scan_evidence"].value.clone();
    for (key, value) in [("target_ratio_verified", json!(true)), ("target_current_hp", json!(3900)),
                         ("target_max_hp", json!(3900)), ("target_identity", json!("asteroid:hp:3900"))] {
        evidence[key] = value;
    }
    ratio.fields.insert("stationary_scan_evidence".into(), FieldValue::new(evidence, at).unwrap());
    assert_eq!(target_reading(Some(&ratio), at, true, true, true).unwrap()["target_max_hp"], json!(3900));
    assert!(target_reading(Some(&ratio), at, true, true, false).is_err());
}

#[test]
fn scanner_evidence_cannot_admit_navigation() {
    let _serial = serial();
    let row = scan_snapshot(None);
    let at = row.acquired_at;
    let reading = target_reading(Some(&row), at, true, true, true).unwrap();
    assert_eq!(reading["scanner_only"], json!(true));
    assert_eq!(target_reading(Some(&row), at, true, true, false).unwrap_err(), "invalid_or_stale_speed");
    let scratch = Scratch::new();
    let mut options = Options::new(provider(&current(row)));
    options.runner = Some(runner(|_, _| Ok(drained(true))));
    options.clock = Arc::new(move || at);
    let controller = ManualAssistController::new(&scratch.0, options).unwrap();
    let state = controller.actions_snapshot();
    assert_eq!(state["routines"]["scan_selected"]["ready"], json!(true));
    assert_eq!(state["routines"]["approach_current_target"]["ready"], json!(false));
    assert_eq!(state["routines"]["approach_current_target"]["reason"], json!("calibrated_navigation_evidence_required"));
    let token = state["assessment_context"]["token"].clone();
    let decision = start(&controller, "approach_current_target", &json!({"assessment_token": token, "supervisor_assessment":
        {"safe_stopped_scene": true, "clear_corridor": true, "aligned_heading": true, "flight_point": true}}));
    assert_eq!(decision["accepted"], json!(false));
    assert!(controller.close(2.0, None));
}

#[test]
fn controller_requires_token_assessment_and_drains_visible_job() {
    let _serial = serial();
    let scratch = Scratch::new();
    let row = snapshot(Scene::default());
    let at = row.acquired_at;
    let mut options = Options::new(provider(&current(row)));
    options.runner = Some(runner_supporting(vec!["visible_scan"], |_, _| Ok(drained(true))));
    options.clock = Arc::new(move || at + 0.1);
    let controller = ManualAssistController::new(&scratch.0, options).unwrap();
    assert_eq!(routine(&controller, "scan_nearby_unscanned")["available"], json!(true));
    assert_eq!(start(&controller, "scan_nearby_unscanned", &json!({}))["accepted"], json!(false));
    let mut body = request(&controller);
    body["assessment_token"] = controller.actions_snapshot()["visible_assessment_context"]["token"].clone();
    assert_eq!(start(&controller, "scan_nearby_unscanned", &body)["accepted"], json!(true));
    assert!(controller.close(2.0, None));
}

#[test]
fn field_scan_starts_from_the_still_scene_token_and_ends_with_or_without_a_seen_stop() {
    let _serial = serial();
    for stopped in [true, false] {
        let scratch = Scratch::new();
        let row = snapshot(Scene::default());
        let at = row.acquired_at;
        let log = calls();
        let seen = log.clone();
        let mut options = Options::new(provider(&current(row)));
        options.runner = Some(runner_supporting(vec!["visible_scan"], move |name, args| {
            seen.lock().unwrap().push(name.into());
            inject(&args);
            Ok(drained(stopped))
        }));
        options.clock = Arc::new(move || at + 0.1);
        let controller = ManualAssistController::new(&scratch.0, options).unwrap();
        assert_eq!(routine(&controller, "scan_field")["available"], json!(true));
        let mut body = request(&controller);
        body["assessment_token"] = controller.actions_snapshot()["visible_assessment_context"]["token"].clone();
        assert_eq!(start(&controller, "scan_field", &body)["accepted"], json!(true));
        wait_for(|| !called(&log).is_empty());
        wait_for(|| owner(&controller).is_null());
        assert!(controller.close(2.0, None));
        assert_eq!(called(&log), ["scan_field"]);
        let error = routine(&controller, "scan_field")["error"].clone();
        assert_eq!(error, if stopped { Value::Null } else { json!("navigation_stop_not_observed") });
    }
}

#[test]
fn npc_fight_runs_tokenless_and_one_at_a_time() {
    let _serial = serial();
    let scratch = Scratch::new();
    let log = calls();
    let release = Arc::new(Event::new());
    let (seen, r) = (log.clone(), release.clone());
    let mut options = Options::new(Arc::new(|| Ok(None)));
    options.runner = Some(runner_supporting(vec!["npc_fight"], move |name, _| {
        seen.lock().unwrap().push(name.into());
        r.wait(Some(2.0));
        Ok(json!({"state": "recorded", "reason": "stopped",
                  "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true}}))
    }));
    options.activation_ready = Some(Arc::new(|| None));
    let controller = ManualAssistController::new(scratch.0.join("c"), options).unwrap();
    let state = routine(&controller, "npc_fight");
    assert!(state["available"] == json!(true) && state["ready"] == json!(true), "{state}");
    assert_eq!(controller.start_action("npc_fight", None).unwrap()["accepted"], json!(true));
    assert_eq!(controller.start_action("npc_fight", None).unwrap()["reason"], json!("input_owner_conflict"));
    wait_for(|| !called(&log).is_empty());
    assert_eq!(called(&log), ["npc_fight"]);
    assert_eq!(stop(&controller, "npc_fight")["accepted"], json!(true));
    release.set();
    controller.close(2.0, None);
}

#[test]
fn unsupported_runner_keeps_npc_fight_unavailable() {
    let _serial = serial();
    let scratch = Scratch::new();
    let scene = current(snapshot(Scene::default()));
    let mut options = Options::new(provider(&scene));
    options.runner = Some(runner(|_, _| Ok(Value::Null)));
    let controller = ManualAssistController::new(&scratch.0, options).unwrap();
    assert_eq!(routine(&controller, "npc_fight")["available"], json!(false));
    assert_eq!(controller.start_action("npc_fight", None).unwrap()["reason"], json!("npc_fight_not_available"));
    assert_eq!(routine(&controller, "scan_field")["reason"], json!("game_window_must_be_2560x1440"));
    assert_eq!(controller.start_action("auto_mine", Some(&json!({"resources": ["Water"]}))).unwrap()["reason"],
               json!("game_window_must_be_2560x1440"));
}

/// test_cockpit_contract's fixture without its HTTP server: a fixed clock the test moves.
struct Cockpit {
    _scratch: Scratch,
    now: Arc<Mutex<f64>>,
    scene: Current,
    log: Calls,
    entered: Arc<Event>,
    release: Arc<Event>,
    controller: Arc<ManualAssistController>,
}

impl Cockpit {
    fn new() -> Self {
        let scratch = Scratch::new();
        let now = Arc::new(Mutex::new(monotonic()));
        let scene = current(snapshot(Scene { at: Some(*now.lock().unwrap()), ..Scene::default() }));
        let log = calls();
        let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let mut options = Options::new(provider(&scene));
        let clock = now.clone();
        options.clock = Arc::new(move || *clock.lock().unwrap());
        let (seen, e, r) = (log.clone(), entered.clone(), release.clone());
        options.runner = Some(runner(move |name, args| {
            seen.lock().unwrap().push(name.into());
            inject(&args);
            e.set();
            r.wait(Some(3.0));
            let mut result = drained(true);
            result["cancel_requested"] = json!(true);
            Ok(result)
        }));
        options.wheel_point = Some(json!([2, 1]));
        let seen = log.clone();
        options.focus_handover_capability = Some(Arc::new(move |_cause: &str| {
            seen.lock().unwrap().push("focus".into());
            Ok(Value::Null)
        }));
        let controller = ManualAssistController::new(scratch.0.join("session"), options).unwrap();
        Cockpit { _scratch: scratch, now, scene, log, entered, release, controller }
    }

    fn fresh(&self, change: impl FnOnce(&mut Scene)) {
        let mut now = self.now.lock().unwrap();
        *now += 1.0;
        let sequence = self.scene.lock().unwrap().sequence + 1;
        let mut scene = Scene { sequence, at: Some(*now), ..Scene::default() };
        change(&mut scene);
        *self.scene.lock().unwrap() = snapshot(scene);
    }

    fn start(&self, request: &Value) -> Value {
        start(&self.controller, "approach_current_target", request)
    }
}

impl Drop for Cockpit {
    fn drop(&mut self) {
        self.release.set();
        self.controller.close(2.0, None);
    }
}

#[test]
fn cockpit_current_hp_unknown_does_not_discard_known_maximum() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    let at = cockpit.scene.lock().unwrap().acquired_at;
    let row = with_field(&cockpit.scene.lock().unwrap(), "target_current_hp", FieldValue::invalid(at, Some("synthetic_incomplete_glyph")).unwrap());
    *cockpit.scene.lock().unwrap() = row;
    let state = cockpit.controller.actions_snapshot();
    let fields = &state["current_observation"]["fields"];
    assert!(fields["target_current_hp"]["value"].is_null());
    assert_eq!(fields["target_current_hp"]["valid"], json!(false));
    assert_eq!(fields["target_current_hp"]["reason"], json!("synthetic_incomplete_glyph"));
    assert_eq!((fields["target_max_hp"]["valid"].clone(), fields["target_max_hp"]["value"].clone()), (json!(true), json!(3900)));
    assert!(!state["assessment_context"].is_null());
    assert_eq!(state["current_observation"]["distance"], json!(1000));
    assert_eq!(state["app_control_enabled"], json!(false));
    assert!(state["ownership"]["owner"].is_null());
    assert!(called(&cockpit.log).is_empty());
}

#[test]
fn cockpit_new_invalid_fields_replace_prior_values_and_stale_context_cannot_arm() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    assert_eq!(cockpit.controller.actions_snapshot()["current_observation"]["speed"], json!(0));
    cockpit.fresh(|_| {});
    let at = *cockpit.now.lock().unwrap();
    let row = with_field(&cockpit.scene.lock().unwrap(), "speed", FieldValue::invalid(at, Some("synthetic_occlusion")).unwrap());
    *cockpit.scene.lock().unwrap() = row;
    let state = cockpit.controller.actions_snapshot();
    assert!(state["current_observation"]["speed"].is_null());
    assert!(state["assessment_context"].is_null());
    cockpit.fresh(|_| {});
    *cockpit.now.lock().unwrap() += 3.0;
    let state = cockpit.controller.actions_snapshot();
    assert_eq!(state["current_observation"]["fields"]["speed"]["fresh"], json!(false));
    assert!(state["assessment_context"].is_null());
    assert_eq!(state["routines"]["approach_current_target"]["ready"], json!(false));
}

#[test]
fn cockpit_distance_is_actual_unclamped_measurement_and_negative_cannot_arm() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    cockpit.fresh(|scene| scene.distance = 4500);
    let state = cockpit.controller.actions_snapshot();
    assert_eq!(state["current_observation"]["distance"], json!(4500));
    assert_eq!(state["routines"]["scan_selected"]["ready"], json!(false));
    assert_eq!(state["routines"]["scan_selected"]["reason"], json!("selected_target_outside_scanner_range"));
    cockpit.fresh(|scene| scene.distance = -1);
    let state = cockpit.controller.actions_snapshot();
    assert_eq!(state["current_observation"]["distance"], json!(-1));
    assert!(state["assessment_context"].is_null());
}

#[test]
fn cockpit_original_checked_token_expires_even_after_fresh_polling() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    let body = request(&cockpit.controller);
    let original = cockpit.controller.actions_snapshot()["assessment_context"].clone();
    for _ in 0..16 {
        cockpit.fresh(|_| {});
        cockpit.controller.actions_snapshot();
    }
    let latest = cockpit.controller.actions_snapshot()["assessment_context"].clone();
    assert_eq!(original["context_key"], latest["context_key"]);
    assert!(latest["expires_at"].as_f64() > original["expires_at"].as_f64());
    let result = cockpit.start(&body);
    assert_eq!(result["reason"], json!("fresh_target_assessment_token_required"));
    assert!(called(&cockpit.log).is_empty());
}

#[test]
fn cockpit_four_assessments_required_and_cancel_remains_reachable_after_stop_everything() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    let body = request(&cockpit.controller);
    for key in ["clear_corridor", "aligned_heading", "safe_stopped_scene", "flight_point"] {
        let mut rejected = body.clone();
        rejected["supervisor_assessment"][key] = json!(false);
        assert_eq!(cockpit.start(&rejected)["reason"], json!("fresh_supervisor_assessments_required"));
    }
    assert!(called(&cockpit.log).is_empty());
    assert_eq!(cockpit.start(&body)["accepted"], json!(true));
    assert!(cockpit.entered.wait(Some(1.0)));
    let state = cockpit.controller.actions_snapshot();
    assert_eq!(state["ownership"]["owner"], json!("approach_current_target"));
    assert_eq!(state["app_control_enabled"], json!(true));
    assert_eq!(state["decisions_enabled"], json!(false));
    assert_eq!(cockpit.controller.stop_everything("panel")["accepted"], json!(true));
    assert_eq!(stop(&cockpit.controller, "approach_current_target")["accepted"], json!(true));
    assert!(!called(&cockpit.log).contains(&"focus".to_string()));
}

#[test]
fn cockpit_disabled_capabilities_and_autopilot_refused() {
    let _serial = serial();
    let cockpit = Cockpit::new();
    assert_eq!(routine(&cockpit.controller, "scan_nearby_unscanned")["available"], json!(false));
    let result = cockpit.controller.request(&json!("autopilot"));
    assert_eq!(result["accepted"], json!(false));
    assert_eq!(result["state"]["actual_mode"], json!("manual"));
    assert_eq!(result["state"]["requested_mode"], json!("autopilot"));
    assert_eq!(result["state"]["last_ack"]["reason"], json!("autopilot_not_attached"));
    assert!(called(&cockpit.log).is_empty());
}

/// test_e2e_wingman.Game: runs until told how to end, as a real run would.
struct Game {
    started: Event,
    finish: Event,
    ending: Mutex<Map<String, Value>>,
    cancels: Mutex<Vec<String>>,
    assessment: Mutex<Value>,
    forward: Mutex<usize>,
    in_front: Event,
    forwarding: Event,
}

impl Game {
    fn new() -> Arc<Self> {
        let game = Game { started: Event::new(), finish: Event::new(), ending: Mutex::new(Map::new()), cancels: Mutex::new(vec![]),
            assessment: Mutex::new(Value::Null), forward: Mutex::new(0), in_front: Event::new(), forwarding: Event::new() };
        game.in_front.set();
        Arc::new(game)
    }

    fn end(&self, ending: Value) {
        self.started.clear();
        *self.ending.lock().unwrap() = ending.as_object().unwrap().clone();
        self.finish.set();
    }
}

impl Runner for Game {
    fn run(&self, _name: &str, args: RunArgs) -> Result<Value, Exception> {
        *self.assessment.lock().unwrap() = args.assessment.clone();
        self.finish.clear();
        inject(&args);
        self.started.set();
        while !self.finish.is_set() {
            if args.cancel_file.exists() {
                self.cancels.lock().unwrap().push(std::fs::read_to_string(&args.cancel_file).unwrap());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut result = json!({"state": "recorded", "reason": "ended", "final_stop_observed": true,
            "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true}});
        for (key, value) in self.ending.lock().unwrap().iter() {
            result[key] = value.clone();
        }
        Ok(result)
    }
    fn supports(&self, name: &str) -> bool {
        ["visible_scan", "spectris_farm", "npc_fight", "auto_mine", "travel", "fly_to"].contains(&name)
    }
    fn has(&self, method: &str) -> bool {
        method == "bring_game_forward"
    }
    fn bring_game_forward(&self, stop: &Arc<Event>) -> bool {
        *self.forward.lock().unwrap() += 1;
        self.forwarding.set();
        while !self.in_front.is_set() && !stop.is_set() {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.in_front.is_set() && !stop.is_set()
    }
}

/// test_e2e_wingman.WingmanTests without its HTTP server and CLI: the controller on a scene, with the event log open.
struct Wingman {
    scratch: Scratch,
    events: PathBuf,
    game: Arc<Game>,
    controller: Arc<ManualAssistController>,
}

fn scene() -> Option<Arc<Snapshot>> {
    let at = monotonic();
    let values = [("asteroid_selected", json!(false)), ("speed", json!(0)), ("hull_current", json!(5005)), ("hull_max", json!(5005)),
                  ("view_revision", json!(1)), ("selection_track_id", json!(1))];
    let fields = values.into_iter().map(|(k, v)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
    let mut row = Snapshot::new(1, 1, 1, at, at, PROFILE, (4, 3), fields);
    row.window_id = "42:17".into();
    Some(Arc::new(row))
}

impl Wingman {
    fn new() -> Self {
        let scratch = Scratch::new();
        let events = scratch.0.join("events");
        event_log::start(events.join("20261124-085935-test.jsonl"));
        let game = Game::new();
        let mut options = Options::new(Arc::new(|| Ok(scene())));
        options.runner = Some(game.clone());
        let controller = ManualAssistController::new(scratch.0.join("session"), options).unwrap();
        Wingman { scratch, events, game, controller }
    }

    fn start(&self, name: &str, request: Value) -> Value {
        let reply = start(&self.controller, name, &request);
        if reply["accepted"] == json!(true) {
            assert!(self.game.started.wait(Some(2.0)), "{name} started");
        }
        reply
    }

    fn farm(&self) -> Value {
        let reply = self.start("spectris_farm", json!({"targets": ["Drones"], "prey": "blue", "max_hp": 1000000}));
        assert_eq!(reply["accepted"], json!(true), "{reply}");
        reply
    }

    fn wait_for_idle(&self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if owner(&self.controller).is_null() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("still owned: {}", self.controller.actions_snapshot()["ownership"]);
    }

    fn logged(&self) -> Vec<Map<String, Value>> {
        event_log::read(self.events.join("20261124-085935-test.jsonl"))
    }

    fn resume_rows(&self) -> Vec<(String, Value)> {
        self.logged().into_iter().filter(|r| ["resume_planned", "resumed", "resume_skipped"].contains(&r["kind"].as_str().unwrap()))
            .map(|r| (r["kind"].as_str().unwrap().to_string(), r["detail"].get("why").cloned().unwrap_or(Value::Null))).collect()
    }

    /// The planned restart's outcome once logged: the restart thread may already be gone.
    fn last_resume_row(&self) -> (String, Value) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.resume_rows().last().unwrap().0 == "resume_planned" && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.resume_rows().last().unwrap().clone()
    }

    fn result(&self, name: &str) -> Value {
        routine(&self.controller, name)["result"].clone()
    }
}

impl Drop for Wingman {
    fn drop(&mut self) {
        self.game.end(json!({}));
        self.controller.close(2.0, None);
        event_log::stop();
        let _ = &self.scratch;
    }
}

const DROPPED: &str = "RuntimeError: SendInput inserted 1/3 events (error 0)";

#[test]
fn e2e_a_run_shows_as_running_until_it_ends_then_its_switch_is_off() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.farm();
    assert_eq!(owner(&wingman.controller), json!("spectris_farm"));
    assert_eq!(*wingman.game.assessment.lock().unwrap(), json!({"targets": ["Drones"], "prey": "blue", "max_hp": 1000000}));
    wingman.game.end(json!({}));
    wingman.wait_for_idle();
    assert_eq!(routine(&wingman.controller, "spectris_farm")["active"], json!(false));
}

#[test]
fn e2e_the_switch_stops_a_run_and_a_closing_dashboard_is_auto_with_its_real_cause() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.farm();
    assert_eq!(wingman.controller.stop_action("spectris_farm", true, Some("cli"), None)["accepted"], json!(true));
    wingman.wait_for_idle();
    assert_eq!(*wingman.game.cancels.lock().unwrap(), ["explicit stop: cli"]);
    let manual = wingman.result("spectris_farm");
    wingman.game.started.clear();
    wingman.farm();
    let cause = "session ended: source_failure: NativeCaptureError: Window capture timed out";
    wingman.controller.close(2.0, Some(cause));
    let auto = wingman.result("spectris_farm");
    assert_eq!((manual["stop"].clone(), manual["cause"].clone(), manual["reason"].clone()),
               (json!("manual"), json!("cli"), json!("explicit_stop")));
    assert_eq!((auto["stop"].clone(), auto["cause"].clone()), (json!("auto"), json!(format!("dashboard closing: {cause}"))));
    assert_eq!(auto["reason"], json!(format!("dashboard closing: {cause}")));
    let ended: Vec<(Value, Value)> = wingman.logged().into_iter().filter(|r| r["kind"] == json!("run_ended"))
        .map(|r| (r["detail"]["stop"].clone(), r["detail"]["cause"].clone())).collect();
    assert_eq!(ended, [(json!("manual"), json!("cli")), (json!("auto"), json!(format!("dashboard closing: {cause}")))]);
}

#[test]
fn e2e_a_run_that_fails_on_its_own_is_an_auto_stop_with_the_failure() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.farm();
    wingman.game.end(json!({"state": "blocked", "reason": "RuntimeError: mining_select_not_delivered: skipped_dependency"}));
    wingman.wait_for_idle();
    let result = wingman.result("spectris_farm");
    assert_eq!((result["stop"].clone(), result["cause"].clone()),
               (json!("auto"), json!("RuntimeError: mining_select_not_delivered: skipped_dependency")));
}

#[test]
fn e2e_auto_mine_ending_without_a_seen_stop_is_off_and_another_mode_can_start() {
    let _serial = serial();
    let wingman = Wingman::new();
    assert_eq!(wingman.start("auto_mine", json!({"resources": ["Water"]}))["accepted"], json!(true));
    wingman.game.end(json!({"reason": "under_attack", "final_stop_observed": false}));
    wingman.wait_for_idle();
    assert!(routine(&wingman.controller, "auto_mine")["error"].as_str().unwrap().contains("navigation_stop_not_observed"));
    wingman.game.started.clear();
    wingman.game.finish.clear();
    wingman.farm();
    assert_eq!(owner(&wingman.controller), json!("spectris_farm"));
}

#[test]
fn e2e_input_still_held_when_a_run_ends_blocks_everything_else() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.farm();
    wingman.game.end(json!({"shutdown": {"input_idle": false, "dispatcher": true, "recognition": true, "source": true}}));
    wait_for(|| wingman.controller.actions_snapshot()["ownership"]["state"] == json!("faulted"));
    assert_eq!(routine(&wingman.controller, "spectris_farm")["reason"], json!("cleanup_unresolved"));
    assert_eq!(start(&wingman.controller, "npc_fight", &json!({}))["reason"], json!("input_owner_conflict"));
}

#[test]
fn e2e_only_one_routine_runs_and_stop_everything_lets_the_next_start() {
    let _serial = serial();
    let wingman = Wingman::new();
    assert_eq!(wingman.controller.stop_everything("stop everything (cli)")["reason"], json!("already_idle"));
    wingman.farm();
    assert_eq!(start(&wingman.controller, "npc_fight", &json!({}))["accepted"], json!(false));
    assert_eq!(wingman.controller.stop_everything("stop everything (cli)")["accepted"], json!(true));
    wingman.wait_for_idle();
    assert_eq!(*wingman.game.cancels.lock().unwrap(), ["explicit stop: stop everything (cli)"]);
    let result = wingman.result("spectris_farm");
    assert_eq!((result["stop"].clone(), result["cause"].clone()), (json!("manual"), json!("stop everything (cli)")));
    wingman.game.started.clear();
    wingman.farm();
    assert_eq!(owner(&wingman.controller), json!("spectris_farm"));
}

#[test]
fn e2e_the_event_log_shows_a_run_start_its_stop_and_a_stop_everything_in_order() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.start("spectris_farm", json!({"targets": ["Platforms", "Drones"], "max_hp": 2000, "platform_hp": 4250}));
    assert_eq!(wingman.controller.stop_action("spectris_farm", true, Some("cli"), None)["accepted"], json!(true));
    wingman.wait_for_idle();
    wingman.controller.stop_everything("stop everything (cli)");
    let rows = wingman.logged();
    let order = ["run_arming", "run_active", "stop_requested", "run_ended", "stop_everything"];
    let kinds: Vec<&str> = rows.iter().map(|r| r["kind"].as_str().unwrap()).filter(|k| order.contains(k)).collect();
    assert_eq!(kinds, order);
    let run = rows.iter().find(|r| r["kind"] == json!("run_arming")).unwrap();
    assert!(run["run_id"].as_str().unwrap().starts_with("manual-assist-"));
    assert_eq!(run["detail"]["routine"], json!("spectris_farm"));
    assert_eq!(run["detail"]["assessment"], json!({"targets": ["Platforms", "Drones"], "prey": "yellow", "max_hp": 2000, "platform_hp": 4250}));
    let monos: Vec<f64> = rows.iter().map(|r| { assert!(r["mono"].is_f64()); r["mono"].as_f64().unwrap() }).collect();
    assert!(monos.windows(2).all(|w| w[0] <= w[1]));
    let ended = rows.iter().find(|r| r["kind"] == json!("run_ended")).unwrap();
    assert_eq!(ended["run_id"], run["run_id"]);
    assert_eq!(rows.iter().find(|r| r["kind"] == json!("stop_everything")).unwrap()["detail"]["source"], json!("stop everything (cli)"));
}

#[test]
fn e2e_a_run_that_fails_by_itself_is_handed_over_and_a_user_stop_is_not() {
    let _serial = serial();
    let wingman = Wingman::new();
    let launched: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(vec![]));
    let seen = launched.clone();
    let hand = Arc::new(Escalation::new(wingman.events.join("hand-over.json"),
        Some(Box::new(move |command: &[String], _cwd: &Path| { seen.lock().unwrap().push(command.to_vec()); Ok("backgrounded".into()) })),
        Some(Box::new(|| false)), None, None));
    wingman.controller.set_on_run_end(Some(Arc::new(move |end: Value| { hand.handle(&end); })));
    wingman.farm();
    wingman.controller.stop_action("spectris_farm", true, Some("cli"), None);
    wingman.wait_for_idle();
    wingman.game.started.clear();
    wingman.game.finish.clear();
    assert_eq!(wingman.start("auto_mine", json!({"resources": ["Water"]}))["accepted"], json!(true));
    wingman.game.end(json!({"reason": "no_rocks_in_view"}));
    wingman.wait_for_idle();
    wait_for(|| !launched.lock().unwrap().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    let launched = launched.lock().unwrap();
    assert_eq!(launched.len(), 1, "the user's stop of the farm started nothing");
    assert!(launched[0].contains(&"--bg".to_string()));
    assert!(launched[0].last().unwrap().contains("Routine: auto_mine."));
}

#[test]
fn an_exrun_patrol_ends_the_approach_or_farm_and_requests_a_home_jump() {
    let _serial = serial();
    for (name, request) in [("fly_to", json!({"spot": "exrun_drones"})),
                            ("spectris_farm", bsgo::wingman::farm("exrun_drones").unwrap())] {
        let wingman = Wingman::new();
        assert_eq!(wingman.start(name, request)["accepted"], true);
        if name == "spectris_farm" {
            assert_eq!(wingman.game.assessment.lock().unwrap()["exrun_drones"], true);
        }
        wingman.game.end(json!({"reason":"colonials_nearby"}));
        assert!(wingman.game.started.wait(Some(3.0)), "home jump after {name}");
        assert_eq!(owner(&wingman.controller), "travel");
        assert_eq!(wingman.game.assessment.lock().unwrap()["sector"], "47 TARTALON");
        wingman.game.end(json!({"reason":"arrived"}));
        wingman.wait_for_idle();
    }
}

#[test]
fn e2e_a_run_ended_by_windows_dropping_input_brings_the_game_forward_and_starts_again() {
    let _serial = serial();
    let wingman = Wingman::new();
    let launched: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(vec![]));
    let seen = launched.clone();
    let hand = Arc::new(Escalation::new(wingman.events.join("hand-over.json"),
        Some(Box::new(move |command: &[String], _cwd: &Path| { seen.lock().unwrap().push(command.to_vec()); Ok("backgrounded".into()) })),
        Some(Box::new(|| false)), None, None));
    wingman.controller.set_on_run_end(Some(Arc::new(move |end: Value| { hand.handle(&end); })));
    assert_eq!(wingman.start("auto_mine", json!({"resources": ["Water"]}))["accepted"], json!(true));
    wingman.game.end(json!({"state": "blocked", "reason": DROPPED}));
    assert!(wingman.game.started.wait(Some(3.0)), "Auto-mine started again");
    assert_eq!(*wingman.game.assessment.lock().unwrap(), json!({"resources": ["Water"]}));
    assert_eq!(*wingman.game.forward.lock().unwrap(), 1);
    assert_eq!(owner(&wingman.controller), json!("auto_mine"));
    assert_eq!(wingman.resume_rows(), [("resume_planned".to_string(), Value::Null), ("resumed".to_string(), Value::Null)]);
    wait_for(|| wingman.logged().iter().any(|r| r["source"] == json!("escalation")));
    let skipped: Vec<Value> = wingman.logged().iter().filter(|r| r["source"] == json!("escalation")).map(|r| r["detail"]["why"].clone()).collect();
    assert_eq!(skipped, [json!("resumed_by_wingman")]);
    assert!(launched.lock().unwrap().is_empty());
}

#[test]
fn e2e_windows_interruptions_restart_a_farm_three_times_in_half_an_hour_then_it_stays_off() {
    let _serial = serial();
    let wingman = Wingman::new();
    wingman.farm();
    for cause in ["RuntimeError: target is not the exact foreground window",
                  "NativeCaptureError: Target client rectangle is occluded at a sampled point (2184, 1290) by 'New notification'",
                  DROPPED] {
        wingman.game.end(json!({"state": "blocked", "reason": cause}));
        assert!(wingman.game.started.wait(Some(3.0)), "{cause}");
    }
    wingman.game.end(json!({"state": "blocked", "reason": DROPPED}));
    wingman.wait_for_idle();
    assert_eq!(wingman.resume_rows().last().unwrap().clone(), ("resume_skipped".to_string(), json!("limit")));
    assert_eq!(*wingman.game.forward.lock().unwrap(), 3);
}

#[test]
fn e2e_a_stop_or_stop_everything_while_the_game_is_brought_forward_starts_nothing() {
    let _serial = serial();
    for everything in [false, true] {
        let wingman = Wingman::new();
        wingman.game.in_front.clear(); // another window keeps the front
        assert_eq!(wingman.start("auto_mine", json!({"resources": ["Tylium"]}))["accepted"], json!(true));
        wingman.game.end(json!({"state": "blocked", "reason": DROPPED}));
        wingman.wait_for_idle();
        assert!(wingman.game.forwarding.wait(Some(2.0)));
        assert_eq!(routine(&wingman.controller, "auto_mine")["waiting_for"], json!("resuming"));
        let reply = if everything { wingman.controller.stop_everything("stop everything (cli)") }
            else { wingman.controller.stop_action("auto_mine", true, Some("cli"), None) };
        assert_eq!(reply["accepted"], json!(true));
        assert_eq!(wingman.last_resume_row(), ("resume_skipped".to_string(), json!("stopped")));
        assert!(!wingman.game.started.is_set());
        assert_eq!(routine(&wingman.controller, "auto_mine")["active"], json!(false));
        assert!(owner(&wingman.controller).is_null());
    }
}

#[test]
fn e2e_threats_user_stops_and_other_failures_are_not_started_again() {
    let _serial = serial();
    let wingman = Wingman::new();
    for ending in [json!({"reason": "hostile_near: blue enemy at 2427 m"}), json!({"state": "blocked", "reason": "no_rocks_in_view"})] {
        assert_eq!(wingman.start("auto_mine", json!({"resources": ["Water"]}))["accepted"], json!(true));
        wingman.game.end(ending);
        wingman.wait_for_idle();
    }
    wingman.farm();
    wingman.controller.stop_action("spectris_farm", true, Some("cli"), None);
    wingman.wait_for_idle();
    assert!(wingman.resume_rows().is_empty());
    assert_eq!(*wingman.game.forward.lock().unwrap(), 0);
}

#[test]
fn tokenless_requests_are_checked_before_they_own_input() {
    let _serial = serial();
    let wingman = Wingman::new();
    for (name, request, reason) in [
        ("spectris_farm", json!({}), "farm_targets_required"),
        ("spectris_farm", json!({"targets": ["Drones"], "prey": "green"}), "farm_options_invalid"),
        ("spectris_farm", json!({"targets": ["Drones"], "max_hp": 0}), "farm_options_invalid"),
        ("spectris_farm", json!({"targets": ["Drones"], "max_hp": 1.5}), "farm_options_invalid"),
        ("auto_mine", json!({"resources": []}), "mining_resources_required"),
        ("auto_mine", json!({"resources": ["Gold"]}), "mining_resources_required"),
        ("npc_fight", json!([1]), "invalid_action_request"),
        ("no_such", json!({}), "unknown_routine")] {
        assert_eq!(start(&wingman.controller, name, &request)["reason"], json!(reason), "{name} {request}");
    }
    assert!(wingman.logged().iter().any(|r| r["kind"] == json!("start_refused") && r["detail"]["reason"] == json!("farm_targets_required")));
    assert!(wingman.game.assessment.lock().unwrap().is_null());
    assert_eq!(wingman.start("auto_mine", json!({"resources": ["Water", "Water", "Tylium"]}))["accepted"], json!(true));
    assert_eq!(*wingman.game.assessment.lock().unwrap(), json!({"resources": ["Water", "Tylium"]}));
}
