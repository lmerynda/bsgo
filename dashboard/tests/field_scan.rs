//! `tests/test_field_scan.py`: scan a view, move a little, scan again; the stop key always goes.

#[path = "support/scripted_keys.rs"]
mod scripted_keys;
#[path = "support/snapshots.rs"]
mod snapshots;

use bsgo::exception::Exception;
use bsgo::field_scan::*;
use bsgo::input::{ActionRecord, RecordingInputBackend};
use bsgo::manual_assist::SnapshotProvider;
use bsgo::ship::{Dispatcher, DispatcherFactory};
use image::RgbImage;
use scripted_keys::KeyDispatcher;
use serde_json::{Map, Value, json};
use snapshots::Shot;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Speed follows the last throttle key; `hull` and `stuck` model trouble.
#[derive(Default)]
struct ShipState {
    dispatcher: Option<Arc<KeyDispatcher>>,
    hull: i64,
    stuck: bool,
    sequence: u64,
}

#[derive(Clone)]
struct Ship(Arc<Mutex<ShipState>>);

impl Ship {
    fn new() -> Self {
        Ship(Arc::new(Mutex::new(ShipState { hull: 5005, ..ShipState::default() })))
    }

    fn observe(&self) -> SnapshotProvider {
        let ship = self.0.clone();
        Arc::new(move || {
            let mut state = ship.lock().unwrap();
            let keys = state.dispatcher.as_ref().map(|d| d.keys()).unwrap_or_default();
            let throttle: Vec<&String> = keys.iter().filter(|k| *k == "PageUp" || *k == "PageDown").collect();
            let moving = throttle.last().is_some_and(|k| *k == "PageUp" || state.stuck);
            state.sequence += 1;
            let shot = Shot { sequence: state.sequence, speed: json!(if moving { 30 } else { 0 }), hull: json!(state.hull),
                              ..Shot::default() };
            Ok(Some(Arc::new(shot.snapshot())))
        })
    }

    fn keys(&self) -> Option<Vec<String>> {
        self.0.lock().unwrap().dispatcher.as_ref().map(|d| d.keys())
    }

    fn thrust_keys(&self) -> Vec<String> {
        self.keys().unwrap().into_iter().filter(|k| k != "click").collect()
    }
}

/// A view whose rocks are all scanned already: the pass reads their colours and sends no scan.
fn view(resource: &str) -> Map<String, Value> {
    scanning(resource, 0)
}

fn scanning(resource: &str, scans: i64) -> Map<String, Value> {
    json!({"state": "recorded", "reason": "visible_pass_complete",
           "visible_scan": {"clicks_sent": 3, "scan_inputs_sent": scans, "rows": [
               {"status": "scan_color_observed", "resource": resource},
               {"status": "scan_sent_result_unverified", "resource": null}]},
           "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true}})
    .as_object().unwrap().clone()
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Scratch {
    let path = std::env::temp_dir().join(format!("bsgo-field-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    Scratch(path)
}

type Hook = Arc<dyn Fn() + Send + Sync>;

/// A dense spot to steer toward, unless `heading` is None (the real dense_heading on an empty frame).
struct Field {
    passes: Option<Box<dyn FnMut() -> Map<String, Value>>>,
    during_move: Option<Hook>,
    heading: Option<Value>,
    /// Views without a dense spot before one shows it.
    heading_after: usize,
    /// Turns in place before a move (`max_turns`); none by default, so a scanned-out view moves.
    turns: usize,
    cycles: Option<i64>,
}

impl Default for Field {
    fn default() -> Self {
        Field { passes: None, during_move: None, heading: Some(json!({"x": 1700, "y": 600, "rocks": 5})), heading_after: 0, turns: 0, cycles: None }
    }
}

struct Outcome {
    result: Map<String, Value>,
    calls: Vec<PathBuf>,
    headings: usize,
}

fn run_field(directory: &Path, ship: &Ship, field: Field) -> Outcome {
    let calls = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let recorded = calls.clone();
    let mut passes = field.passes.unwrap_or_else(|| Box::new(|| view("Tylium")));
    let runner: PassRunner = Box::new(move |path: &Path| {
        recorded.lock().unwrap().push(path.to_path_buf());
        Ok(passes())
    });
    let (owner, during_move) = (ship.clone(), field.during_move.clone());
    let factory: DispatcherFactory = Arc::new(move |backend: Arc<RecordingInputBackend>, _journal| {
        let dispatcher = KeyDispatcher::new(backend.clone());
        owner.0.lock().unwrap().dispatcher = Some(dispatcher.clone());
        if let Some(hook) = during_move.clone() {
            backend.add_delivery_gate(Arc::new(|_record: &ActionRecord| true), Arc::new(move |record: &ActionRecord, _outcome: &str| {
                if record.key.as_deref() == Some("PageUp") && record.kind == "key_up" {
                    hook();
                }
            }));
        }
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    let mut options = FieldScanOptions::new(ship.observe(), "test", (2560, 1440), &directory.join("cancel"));
    (options.scope, options.max_distance, options.brake_margin, options.turn_seconds, options.stop_timeout, options.cycles) =
        ("synthetic".into(), 30.0, 5.0, 0.05, 1.5, field.cycles);
    (options.settle_seconds, options.max_turns) = (0.3, field.turns);
    options.frame = Some(Box::new(|| Ok(Some(RgbImage::new(2560, 1440)))));
    let headings = Arc::new(AtomicUsize::new(0));
    if let Some(heading) = field.heading {
        let counted = headings.clone();
        options.heading_of = Box::new(move |_image| {
            (counted.fetch_add(1, Ordering::SeqCst) >= field.heading_after).then(|| heading.clone())
        });
    }
    let result = run_field_scan(&directory.join("run"), runner, &factory, options).unwrap();
    let calls = calls.lock().unwrap().clone();
    Outcome { result, calls, headings: headings.load(Ordering::SeqCst) }
}

fn all_true(value: &Value) -> bool {
    value.as_object().unwrap().values().all(|v| v == &json!(true))
}

#[test]
fn scans_moves_and_scans_the_next_view() {
    let directory = scratch();
    let ship = Ship::new();
    let run = run_field(&directory.0, &ship, Field { cycles: Some(2), ..Field::default() });
    let r = &run.result;
    assert_eq!(run.calls.len(), 2);
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"]);
    assert_eq!((&r["state"], &r["reason"]), (&json!("recorded"), &json!("cycle_limit_reached")));
    assert_eq!((&r["moves"], &r["scans"], &r["resources"]), (&json!(1), &json!(0), &json!({"Tylium": 2})));
    // Braking 5 m before 30 m.
    let travelled = r["legs"][0]["travelled_m"].as_i64().unwrap();
    assert!((20..=30).contains(&travelled), "{}", r["legs"]);
    assert_eq!(r["final_stop_observed"], true);
    assert!(all_true(&r["shutdown"]));
    // The panel's decision graph: what each pass found and where the ship went.
    let decisions = r["loop"]["decisions"].as_array().unwrap();
    let kinds: Vec<&Value> = decisions.iter().map(|row| &row["kind"]).collect();
    assert_eq!(kinds, ["scanned", "heading", "moved", "scanned", "ended"]);
    assert_eq!((&decisions[0]["found"], &decisions[1]["rocks"]), (&json!(1), &json!(5))); // one Tylium per view
    assert_eq!(decisions[2]["travelled_m"], r["legs"][0]["travelled_m"]);
    assert_eq!(r["loop"]["step"], "ended");
    // Each view's pass gets its own numbered directory.
    assert_eq!(run.calls[1].file_name().unwrap(), "view-002");
}

#[test]
fn while_a_pass_still_scans_the_view_is_scanned_again_in_place_and_only_a_scanned_out_view_moves() {
    // Live 2026-12-14 in Hatir: a pass scanned 13 rocks and the run flew off 1 km anyway.
    let directory = scratch();
    let ship = Ship::new();
    let mut scans = vec![13, 7, 0, 0].into_iter();
    let passes = Box::new(move || scanning("Tylium", scans.next().unwrap_or(0)));
    let run = run_field(&directory.0, &ship, Field { passes: Some(passes), cycles: Some(4), ..Field::default() });
    let r = &run.result;
    assert_eq!(run.calls.len(), 4);
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"], "one move, after the scanned-out third view");
    assert_eq!((&r["moves"], &r["scans"]), (&json!(1), &json!(20)));
    let kinds: Vec<&Value> = r["loop"]["decisions"].as_array().unwrap().iter().map(|row| &row["kind"]).collect();
    assert_eq!(kinds, ["scanned", "stay", "scanned", "stay", "scanned", "heading", "moved", "scanned", "ended"]);
    assert_eq!(r["loop"]["decisions"][1]["scans"], json!(13));
}

#[test]
fn a_pass_cut_short_at_once_is_scanned_again_before_any_move() {
    // Live in Calibaan: the first pass ended at once and the ship moved off unscanned.
    let directory = scratch();
    let ship = Ship::new();
    let mut reasons = vec!["view_changed_restart_scan", "visible_pass_complete"].into_iter();
    let passes = Box::new(move || {
        let mut outcome = view("Tylium");
        outcome.insert("reason".into(), json!(reasons.next().unwrap_or("visible_pass_complete")));
        outcome
    });
    let run = run_field(&directory.0, &ship, Field { passes: Some(passes), cycles: Some(2), ..Field::default() });
    assert_eq!(run.calls.len(), 2);
    assert!(ship.keys().is_none(), "no input before a pass completed");
    let first = &run.result["loop"]["decisions"][0];
    assert_eq!((&first["kind"], &first["reason"]), (&json!("scan_again"), &json!("view_changed_restart_scan")));
}

#[test]
fn with_nothing_dense_to_steer_toward_it_turns_the_whole_circle_then_ends_instead_of_flying_blind() {
    let directory = scratch();
    let ship = Ship::new();
    // The real heading reader on an empty frame finds nothing; the real turn point finds sky.
    let run = run_field(&directory.0, &ship, Field { heading: None, turns: 4, ..Field::default() });
    assert_eq!((&run.result["state"], &run.result["reason"]), (&json!("recorded"), &json!("no_dense_rocks_to_move_toward")));
    assert_eq!(ship.keys().unwrap(), ["click"; 13], "a whole circle of turns, no thrust");
    let buttons = ship.0.lock().unwrap().dispatcher.as_ref().unwrap().buttons();
    assert!(buttons.iter().all(|(_, button)| button == "right"), "{buttons:?}");
    assert_eq!((run.calls.len(), &run.result["moves"]), (14, &json!(0)), "the first view and one after each turn");
}

#[test]
fn a_belt_left_behind_by_the_first_turns_is_found_by_turning_on() {
    // Live 2026-12-28 in Crucis: the views after four turns held no cluster, the belt lay behind.
    let directory = scratch();
    let ship = Ship::new();
    let run = run_field(&directory.0, &ship, Field { heading_after: 3, turns: 4, cycles: Some(9), ..Field::default() });
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"]);
    let buttons: Vec<String> = ship.0.lock().unwrap().dispatcher.as_ref().unwrap().buttons().into_iter().map(|(_, b)| b).collect();
    assert_eq!(buttons, ["right", "right", "right", "right", "right", "right", "right", "left"], "seven turns, then the heading click");
    assert_eq!((&run.result["moves"], &run.result["reason"]), (&json!(1), &json!("cycle_limit_reached")));
}

#[test]
fn a_scanned_out_view_turns_the_ship_all_around_before_it_flies_to_a_dense_spot() {
    // The user, 2026-12-16 in Hatir: rocks all around and the run kept flying off.
    let directory = scratch();
    let ship = Ship::new();
    let run = run_field(&directory.0, &ship, Field { turns: 2, cycles: Some(4), ..Field::default() });
    assert_eq!(run.headings, 1, "the heading is looked for only once the turns are used");
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"]);
    let buttons: Vec<String> = ship.0.lock().unwrap().dispatcher.as_ref().unwrap().buttons().into_iter().map(|(_, b)| b).collect();
    assert_eq!(buttons, ["right", "right", "left"], "two turns, then the heading click");
    let kinds: Vec<&Value> = run.result["loop"]["decisions"].as_array().unwrap().iter().map(|d| &d["kind"]).collect();
    assert!(kinds.windows(2).any(|w| w == [&json!("turn"), &json!("scanned")]), "{kinds:?}");
}

#[test]
fn steers_toward_the_dense_spot_before_thrust() {
    let directory = scratch();
    let ship = Ship::new();
    let run = run_field(&directory.0, &ship, Field { heading: Some(json!({"x": 1700, "y": 600, "rocks": 9})), cycles: Some(2),
                                                     ..Field::default() });
    assert_eq!(run.headings, 1);
    assert_eq!(ship.keys().unwrap(), ["click", "PageUp", "PageDown"]);
    assert_eq!(ship.0.lock().unwrap().dispatcher.as_ref().unwrap().buttons()[0].0, (1700, 600));
    assert_eq!(run.result["legs"][0]["heading"]["rocks"], 9);
}

#[test]
fn a_hull_below_half_while_moving_stops_and_ends() {
    let directory = scratch();
    let ship = Ship::new();
    let hurt = ship.clone();
    let run = run_field(&directory.0, &ship, Field { during_move: Some(Arc::new(move || hurt.0.lock().unwrap().hull = 2400)),
                                                     ..Field::default() });
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"]);
    assert!(run.result["reason"].as_str().unwrap().contains("hull_below_half_while_moving"), "{:?}", run.result["reason"]);
    assert_eq!(run.result["final_stop_observed"], true);
    assert_eq!(run.calls.len(), 1);
}

#[test]
fn a_stop_request_while_moving_still_sends_the_stop_key() {
    let directory = scratch();
    let ship = Ship::new();
    let cancel = directory.0.join("cancel");
    let run = run_field(&directory.0, &ship, Field { during_move: Some(Arc::new(move || std::fs::write(&cancel, "").unwrap())),
                                                     ..Field::default() });
    assert_eq!(ship.thrust_keys(), ["PageUp", "PageDown"]);
    assert_eq!(run.result["final_stop_observed"], true);
    assert_eq!(run.result["cancel_requested"], true);
}

#[test]
fn an_unobserved_stop_is_reported_so_ownership_is_kept() {
    let directory = scratch();
    let ship = Ship::new();
    ship.0.lock().unwrap().stuck = true;
    let run = run_field(&directory.0, &ship, Field { cycles: Some(2), ..Field::default() });
    assert!(run.result["reason"].as_str().unwrap().contains("stop_not_observed"), "{:?}", run.result["reason"]);
    assert_eq!(run.result["final_stop_observed"], false);
}

#[test]
fn a_stop_during_a_pass_is_a_normal_end() {
    let directory = scratch();
    let ship = Ship::new();
    let cancel = directory.0.join("cancel");
    let passes = Box::new(move || {
        std::fs::write(&cancel, "").unwrap();
        let mut outcome = view("Tylium");
        outcome.insert("state".into(), json!("blocked"));
        outcome.insert("reason".into(), json!("cancel_requested"));
        outcome
    });
    let run = run_field(&directory.0, &ship, Field { passes: Some(passes), ..Field::default() });
    assert_eq!((&run.result["state"], &run.result["reason"]), (&json!("recorded"), &json!("stopped")));
    assert!(ship.keys().is_none());
}

#[test]
fn a_fatal_pass_ends_without_moving() {
    let directory = scratch();
    let ship = Ship::new();
    let passes = Box::new(|| {
        let mut outcome = view("Tylium");
        outcome.insert("state".into(), json!("blocked"));
        outcome.insert("reason".into(), json!("energy_reserve_unverified_or_low"));
        outcome
    });
    let run = run_field(&directory.0, &ship, Field { passes: Some(passes), ..Field::default() });
    assert_eq!(run.calls.len(), 1);
    assert!(ship.keys().is_none());
    assert_eq!(run.result["reason"], "RuntimeError: pass_ended: energy_reserve_unverified_or_low");
}

#[test]
fn a_moving_or_damaged_ship_never_starts() {
    for (speed, hull) in [(30, 5005), (0, 2400)] {
        let directory = scratch();
        let ship = Ship::new();
        ship.0.lock().unwrap().hull = hull;
        let observe: SnapshotProvider = Arc::new(move || Ok(Some(Arc::new(Shot { speed: json!(speed), hull: json!(hull), ..Shot::default() }.snapshot()))));
        let factory: DispatcherFactory = Arc::new(|backend, _| Ok(KeyDispatcher::new(backend) as Arc<dyn Dispatcher>));
        let mut options = FieldScanOptions::new(observe, "test", (2560, 1440), &directory.0.join("cancel"));
        options.scope = "synthetic".into();
        let result = run_field_scan(&directory.0.join("run"), Box::new(|_: &Path| -> Result<Map<String, Value>, Exception> {
            panic!("no pass without a stopped ship")
        }), &factory, options).unwrap();
        assert_eq!(result["reason"], "RuntimeError: stopped_ship_with_half_hull_required", "speed {speed} hull {hull}");
        assert_eq!(result["cycles"], 0);
    }
}

#[test]
fn limits_are_checked_before_any_run() {
    let directory = scratch();
    let ship = Ship::new();
    for (name, change, expected) in [
        ("scope", Box::new(|o: &mut FieldScanOptions| o.scope = "live".into()) as Box<dyn Fn(&mut FieldScanOptions)>, "scope"),
        ("over 1000", Box::new(|o: &mut FieldScanOptions| o.max_distance = 1000.5), "max_distance"),
        ("margin past distance", Box::new(|o: &mut FieldScanOptions| o.brake_margin = 1000.0), "max_distance"),
        ("zero margin", Box::new(|o: &mut FieldScanOptions| o.brake_margin = 0.0), "max_distance"),
        ("no distance", Box::new(|o: &mut FieldScanOptions| o.max_distance = f64::NAN), "max_distance"),
        ("zero cycles", Box::new(|o: &mut FieldScanOptions| o.cycles = Some(0)), "cycles"),
        ("negative cycles", Box::new(|o: &mut FieldScanOptions| o.cycles = Some(-1)), "cycles")] {
        let mut options = FieldScanOptions::new(ship.observe(), "test", (2560, 1440), &directory.0.join("cancel"));
        change(&mut options);
        let factory: DispatcherFactory = Arc::new(|backend, _| Ok(KeyDispatcher::new(backend) as Arc<dyn Dispatcher>));
        let refused = run_field_scan(&directory.0.join("run"), Box::new(|_: &Path| -> Result<Map<String, Value>, Exception> {
            panic!("refused")
        }), &factory, options).unwrap_err();
        assert_eq!(refused.described(), format!("ValueError: {expected}"), "{name}");
    }
    assert!(!directory.0.join("run").exists(), "nothing is written for a refused run");
}
