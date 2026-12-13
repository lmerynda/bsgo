//! run_program around small programs on a scripted screen: ui_probe end to end, a gear change that
//! stops at the first step not shown (clicking nothing more), and a program's error, stop and
//! cleanup paths. Every input goes to the test's KeyDispatcher; nothing reaches the desktop.

#[path = "support/key_dispatcher.rs"]
mod support;

use bsgo::exception::Exception;
use bsgo::fixtures;
use bsgo::gear;
use bsgo::program::{Core, Program, RunOptions, run_program};
use bsgo::ship::{Dispatcher, Ship};
use bsgo::station::{self, Anchor};
use bsgo::ui_probe::run_ui_probe;
use image::RgbImage;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use support::{KeyDispatcher, Scratch, snapshot};

type Screen = Arc<Mutex<RgbImage>>;

struct Rig {
    keys: Arc<Mutex<Vec<String>>>,
    clicks: Arc<Mutex<Vec<(i64, i64)>>>,
}

/// Options for a run on `screen`; `on_click` may change it.
fn options(directory: &std::path::Path, screen: &Screen, on_click: impl Fn((i64, i64), &Screen) + Send + Sync + 'static) -> (RunOptions, Rig) {
    let rig = Rig { keys: Arc::default(), clicks: Arc::default() };
    let (keys, clicks, clicked) = (rig.keys.clone(), rig.clicks.clone(), screen.clone());
    let factory = Box::new(move |backend, _run| {
        let on_click: support::OnClick = Arc::new(move |point| {
            clicks.lock().unwrap().push(point);
            on_click(point, &clicked);
        });
        Ok(KeyDispatcher::new(backend, Some(on_click), keys) as Arc<dyn Dispatcher>)
    });
    let shown = screen.clone();
    let frame = Arc::new(move || -> Result<RgbImage, Exception> { Ok(shown.lock().unwrap().clone()) });
    let observe = Arc::new(|| Ok(Some(Arc::new(snapshot(Some(5005), Some(5005))))));
    let mut options = RunOptions::new(factory, observe, frame, "test", (2560, 1440), directory.join("cancel"));
    options.scope = "synthetic".into();
    (options, rig)
}

fn quick() -> bsgo::ship_change::Sleep {
    Arc::new(|seconds: f64| std::thread::sleep(std::time::Duration::from_secs_f64(seconds.min(0.01))))
}

fn lines(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn a_ui_probe_sends_each_step_and_keeps_a_frame_after_it() {
    let scratch = Scratch::new("ui-probe");
    let screen: Screen = Arc::new(Mutex::new(RgbImage::new(2560, 1440)));
    let (options, rig) = options(&scratch.0, &screen, |_, _| {});
    let steps = json!([{"click": [10, 20], "button": "right", "label": "open shop!"}, {"key": "Escape"}, {"wait": 0},
                       {"hover": [5, 6]}, {"drag": [1, 2, 3, 4]}, {"double": [7, 8]}]);
    let output = scratch.0.join("run");
    let result = run_ui_probe(&output, &steps, Some(quick()), options).unwrap();
    assert_eq!((&result["state"], &result["reason"]), (&json!("recorded"), &json!("probed")));
    assert_eq!(result["frames"], json!(["00-start.png", "01-open-shop-.png", "02-key.png", "03-wait.png", "04-hover.png",
                                        "05-drag.png", "06-double.png"]));
    for name in result["frames"].as_array().unwrap() {
        assert!(output.join("frames").join(name.as_str().unwrap()).exists(), "{name}");
    }
    assert_eq!(*rig.keys.lock().unwrap(), ["click", "Escape", "click", "click"]);
    assert_eq!(*rig.clicks.lock().unwrap(), [(10, 20), (7, 8), (7, 8)]);
    assert_eq!(result["shutdown"], json!({"dispatcher": true, "input_idle": true, "recognition": true, "source": true}));
    assert!(result["run_id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!((&result["cancel_requested"], &result["stopped_by"]), (&json!(false), &Value::Null));
    assert!(result["rewards"].get("totals").is_some(), "the reward log's summary");
    // Every decision in the run's timeline, the panel's newest twelve in the result.
    let timeline: Vec<String> = lines(&output.join("ui_probe").join("timeline.jsonl")).iter()
        .map(|row| row["decision"].as_str().unwrap().to_string()).collect();
    assert_eq!(timeline, ["step", "step", "step", "step", "step", "step", "ended"]);
    assert_eq!(result["loop"]["step"], "ended");
    let report: Value = serde_json::from_slice(&std::fs::read(output.join("ui_probe").join("report.json")).unwrap()).unwrap();
    assert_eq!(report["result"]["reason"], "probed");
}

#[test]
fn bad_steps_are_refused_before_any_run() {
    let scratch = Scratch::new("ui-probe");
    let screen: Screen = Arc::new(Mutex::new(RgbImage::new(64, 36)));
    let (options, rig) = options(&scratch.0, &screen, |_, _| {});
    let error = run_ui_probe(&scratch.0.join("run"), &json!([{"click": [1]}]), Some(quick()), options).unwrap_err();
    assert_eq!(error.described(), "ValueError: step 0: click needs [x, y]");
    assert!(!scratch.0.join("run").exists());
    assert!(rig.keys.lock().unwrap().is_empty());
}

#[test]
fn a_gear_change_stops_at_the_first_step_not_shown_and_confirms_nothing() {
    fixtures::ensure();
    let scratch = Scratch::new("gear-change");
    let docked = fixtures::image("tools/offline-bot/tests/fixtures/station/docked.png");
    assert!(station::docked(Some(&docked), None) && !gear::shop_open(Some(&docked), None, &gear::crops()));
    let screen: Screen = Arc::new(Mutex::new(docked.clone()));
    let shop = station::point(&docked, gear::ITEM_SHOP, Anchor::Bottom, None);
    // The Item Shop button opens the shop's hold; nothing answers the drag with a dialog.
    let (options, rig) = options(&scratch.0, &screen, move |point, screen| {
        if point == shop {
            *screen.lock().unwrap() = fixtures::image("tools/offline-bot/tests/fixtures/gear/hold-weapons.png");
        }
    });
    let output = scratch.0.join("runs").join("gear");
    let result = gear::run_gear_change(&output, &json!("Jormung"), &json!([{"uninstall": {"slot": "W3"}}, {"install": {"row": 0, "slot": "W2"}}]),
                                       Some(quick()), options).unwrap();
    assert_eq!(result["reason"], "uninstall_dialog_not_shown", "{}", result["loop"]);
    assert_eq!(result["done"], json!([]));
    let clicks = rig.clicks.lock().unwrap().clone();
    let hold = station::point(&docked, gear::TABS[1].1, Anchor::Centre, None);
    assert_eq!(clicks, [shop, hold], "the shop and its HOLD tab, no confirm and no cancel");
    let kinds: Vec<&str> = result["loop"]["decisions"].as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["gear_failed", "ended"]);
    let frames: Vec<String> = std::fs::read_dir(output.join("frames")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(frames, ["00-hold-weapons.png", "01-failed.png"]);
}

#[test]
fn a_gear_change_off_the_station_is_refused_by_its_own_check() {
    fixtures::ensure();
    let scratch = Scratch::new("gear-change");
    let flight = fixtures::image("tools/offline-bot/tests/fixtures/station/flight-start.png");
    let screen: Screen = Arc::new(Mutex::new(flight));
    let (options, rig) = options(&scratch.0, &screen, |_, _| {});
    let result = gear::run_gear_change(&scratch.0.join("runs").join("gear"), &json!("Hel"), &json!([{"clear": {"slots": ["W1"]}}]),
                                       Some(quick()), options).unwrap();
    assert_eq!(result["reason"], "not_docked");
    assert!(rig.clicks.lock().unwrap().is_empty());
    assert!(gear::run_gear_change(&scratch.0.join("other"), &json!("Surtur"), &json!([{"forget": {}}]), None,
                                  self::options(&scratch.0, &Arc::new(Mutex::new(RgbImage::new(4, 4))), |_, _| {}).0).is_err());
}

/// A program that presses G, then fails or waits for a stop; G is a cleanup key.
struct Presser {
    core: Core,
    fail: bool,
    cleaned: Arc<AtomicUsize>,
}

impl Program for Presser {
    fn core(&self) -> &Core {
        &self.core
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        match name {
            "start" => {
                ship.add_cleanup_key("G");
                ship.press("G", Some("weapons_on"))?;
                self.decide("pressed", vec![("key", json!("G"))]);
                if self.fail {
                    return Err(Exception::runtime("synthetic_failure"));
                }
                Ok(Some("wait".into()))
            }
            _ => {
                std::thread::sleep(std::time::Duration::from_millis(10));
                Ok(Some("wait".into()))
            }
        }
    }

    fn cleanup(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        self.cleaned.fetch_add(1, Ordering::SeqCst);
        ship.press("G", Some("weapons_off")).map(|_| ())
    }

    fn finish(&mut self, _ship: &Arc<Ship>) -> Vec<(String, Value)> {
        vec![("finished".into(), json!(true))]
    }
}

#[test]
fn an_error_is_a_blocked_run_and_cleanup_still_switches_off() {
    let scratch = Scratch::new("program");
    let screen: Screen = Arc::new(Mutex::new(RgbImage::new(64, 36)));
    let (options, rig) = options(&scratch.0, &screen, |_, _| {});
    let cleaned = Arc::new(AtomicUsize::new(0));
    let mut program = Presser { core: Core::new("presser"), fail: true, cleaned: cleaned.clone() };
    let log = bsgo::event_log::start(scratch.0.join("events.jsonl"));
    let result = run_program(&mut program, &scratch.0.join("run"), options).unwrap();
    bsgo::event_log::stop();
    assert_eq!((&result["state"], &result["reason"]), (&json!("blocked"), &json!("RuntimeError: synthetic_failure")));
    let logged: Vec<_> = bsgo::event_log::read(&log).into_iter().filter(|row| row["source"] == "presser" && row["kind"] == "error").collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["detail"]["error"], json!("RuntimeError: synthetic_failure"), "Python logs f\"{{type(exc).__name__}}: {{exc}}\"");
    assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    assert_eq!(*rig.keys.lock().unwrap(), ["G", "G"], "on, then off in cleanup");
    assert_eq!(result["finished"], json!(true));
    assert_eq!(result["sector"], Value::Null, "a black frame has no top bar");
}

#[test]
fn a_stop_file_ends_the_run_as_stopped_by_whoever_wrote_it() {
    let scratch = Scratch::new("program");
    let screen: Screen = Arc::new(Mutex::new(RgbImage::new(64, 36)));
    let (options, rig) = options(&scratch.0, &screen, |_, _| {});
    let cancel = scratch.0.join("cancel");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::write(cancel, "explicit stop: panel switch\n").unwrap();
    });
    let mut program = Presser { core: Core::new("presser"), fail: false, cleaned: Arc::default() };
    let result = run_program(&mut program, &scratch.0.join("run"), options).unwrap();
    writer.join().unwrap();
    assert_eq!((&result["state"], &result["reason"]), (&json!("recorded"), &json!("stopped")));
    assert_eq!(result["stopped_by"], "explicit stop: panel switch");
    assert_eq!(result["cancel_requested"], json!(true));
    assert_eq!(*rig.keys.lock().unwrap(), ["G", "G"], "a cleanup key passes the gate after the stop");
}

#[test]
fn a_scope_other_than_native_or_synthetic_is_refused() {
    let scratch = Scratch::new("program");
    let screen: Screen = Arc::new(Mutex::new(RgbImage::new(4, 4)));
    let (mut options, _rig) = options(&scratch.0, &screen, |_, _| {});
    options.scope = "live".into();
    let mut program = Presser { core: Core::new("presser"), fail: false, cleaned: Arc::default() };
    assert_eq!(run_program(&mut program, &scratch.0.join("run"), options).unwrap_err().described(), "ValueError: scope");
}
