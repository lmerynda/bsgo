//! The ship layer on a fake dispatcher and a synthetic scene: the delivery gate, retries, hull
//! guard, focus waits, capture retries and the lost-HUD watch. (Python tested these through the
//! programs; these cases pin each rule on its own.)

#[path = "support/fake_dispatcher.rs"]
mod fake_dispatcher;

use bsgo::exception::Exception;
use bsgo::input::{BackendOptions, RecordingInputBackend};
use bsgo::ship::{Frame, HudWatch, Observe, Ship, ShipOptions};
use bsgo::state::{FieldValue, Snapshot};
use fake_dispatcher::FakeDispatcher;
use image::{Rgb, RgbImage};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-ship-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn monotonic() -> f64 {
    bsgo::clock::monotonic()
}

fn scene(values: &[(&str, Value)], at: f64) -> Snapshot {
    let fields: IndexMap<String, FieldValue> = values.iter().map(|(k, v)| (k.to_string(), FieldValue::new(v.clone(), at).unwrap())).collect();
    Snapshot::new(1, 1, 1, at, at, "largehud-20261003", (2560, 1440), fields)
}

/// A fresh image each look with this hull.
fn hull_scene(hull: Arc<Mutex<Option<i64>>>) -> Observe {
    Arc::new(move || {
        let values = match *hull.lock().unwrap() {
            Some(hull) => vec![("hull_current", json!(hull)), ("hull_max", json!(5005))],
            None => vec![],
        };
        Ok(Some(Arc::new(scene(&values, monotonic()))))
    })
}

fn black() -> Frame {
    Arc::new(|| Ok(RgbImage::new(64, 36)))
}

struct Rig {
    scratch: Scratch,
    hull: Arc<Mutex<Option<i64>>>,
    ship: Ship,
    dispatcher: Arc<FakeDispatcher>,
}

fn ship_rig(change: impl FnOnce(&mut ShipOptions)) -> Rig {
    let scratch = Scratch::new();
    let hull = Arc::new(Mutex::new(Some(5005)));
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions::default()).unwrap());
    let mut options = ShipOptions::new(hull_scene(hull.clone()), black(), scratch.0.join("cancel"));
    options.hull_wait = 0.3;
    change(&mut options);
    let ship = Ship::new(backend.clone(), options).unwrap();
    let dispatcher = FakeDispatcher::new(backend);
    bsgo::ship::Dispatcher::start(dispatcher.as_ref()).unwrap();
    ship.set_dispatcher(Some(dispatcher.clone()));
    Rig { scratch, hull, ship, dispatcher }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = bsgo::ship::Dispatcher::stop(self.dispatcher.as_ref(), 2.0);
    }
}

#[test]
fn keys_and_clicks_reach_the_game_on_a_half_hull_image() {
    let rig = ship_rig(|_| {});
    let before = monotonic();
    let at = rig.ship.press("G", None).unwrap();
    assert!(at >= before);
    rig.ship.click(10, 20, "select", "left").unwrap();
    rig.ship.hover(5, 5, "hover").unwrap();
    rig.ship.drag(1, 2, 3, 4, "gear_drag_install", "left").unwrap();
    assert_eq!(rig.dispatcher.keys(), ["G"]);
    let records = rig.ship.backend.records();
    assert_eq!(records[0].reason, "key_g");
    assert_eq!(records.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(), ["key_down", "key_up", "mouse_click", "mouse_move", "mouse_drag"]);
}

#[test]
fn a_hull_below_the_floor_ends_input_as_hull_below_half() {
    let rig = ship_rig(|_| {});
    *rig.hull.lock().unwrap() = Some(2400);
    let error = rig.ship.press("G", None).unwrap_err();
    assert_eq!(error.described(), "RuntimeError: hull_below_half: G_not_delivered: skipped_dependency");
    // A program's own floor lets a scratched hull through.
    let low = ship_rig(|options| options.hull_floor = 0.25);
    *low.hull.lock().unwrap() = Some(2400);
    low.ship.press("G", None).unwrap();
}

#[test]
fn an_unread_hull_is_retried_and_then_refused() {
    let rig = ship_rig(|_| {});
    *rig.hull.lock().unwrap() = None;
    let started = monotonic();
    let error = rig.ship.click(1, 1, "select", "left").unwrap_err();
    assert_eq!(error.message, "select_not_delivered: skipped_dependency");
    assert!(monotonic() - started >= 0.6, "three tries, each waiting for a hull reading");
    assert_eq!(rig.ship.backend.records().len(), 3);
}

#[test]
fn after_a_stop_only_cleanup_keys_pass() {
    let rig = ship_rig(|_| {});
    rig.ship.add_cleanup_key("G");
    std::fs::write(rig.scratch.0.join("cancel"), "explicit stop: cli").unwrap();
    assert!(rig.ship.canceled());
    let error = rig.ship.press("Z", None).unwrap_err();
    assert_eq!(error.message, "Z_not_delivered: skipped_dependency");
    assert_eq!(rig.ship.backend.records().len(), 2, "a stop is not retried");
    rig.ship.press("G", Some("weapons_off")).unwrap();
    assert_eq!(rig.dispatcher.keys(), ["G"]);
}

#[test]
fn a_programs_guard_replaces_the_hull_gate() {
    let rig = ship_rig(|options| options.guard = Some(Arc::new(|record| record.kind != "mouse_click")));
    *rig.hull.lock().unwrap() = None;
    rig.ship.press("PageDown", None).unwrap();
    assert!(rig.ship.click(1, 1, "select", "left").is_err());
}

/// Live 2026-12-25 in Hatir: a freeze held a click for 1.85 s and a 1.5 s wait ended the run.
#[test]
fn a_click_held_by_a_short_freeze_is_still_delivered() {
    let rig = ship_rig(|_| {});
    *rig.dispatcher.stall.lock().unwrap() = 1.9;
    let before = monotonic();
    let at = rig.ship.click(2662, 1386, "mining_select", "left").unwrap();
    assert!(at - before >= 1.9);
    assert_eq!(rig.ship.backend.records().len(), 1, "waited for, not clicked again");
}

#[test]
fn no_dispatcher_answer_is_a_delivery_timeout() {
    let scratch = Scratch::new();
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions::default()).unwrap());
    let mut options = ShipOptions::new(hull_scene(Arc::new(Mutex::new(Some(5005)))), black(), scratch.0.join("cancel"));
    options.delivery_timeout = 0.1;
    let ship = Ship::new(backend.clone(), options).unwrap();
    assert_eq!(ship.press("G", None).unwrap_err().kind, "AttributeError");
    let silent = FakeDispatcher::new(backend);
    ship.set_dispatcher(Some(silent));
    assert_eq!(ship.press("G", None).unwrap_err().described(), "RuntimeError: G_delivery_timeout");
}

#[test]
fn focus_is_waited_for_and_a_window_that_never_returns_ends_the_run() {
    let flips = Arc::new(Mutex::new(0));
    let counter = flips.clone();
    let rig = ship_rig(move |options| {
        options.focus_wait = 2.0;
        options.focused = Some(Arc::new(move || { *counter.lock().unwrap() += 1; *counter.lock().unwrap() > 2 }));
    });
    rig.ship.press("G", None).unwrap();
    assert!(*flips.lock().unwrap() >= 3);
    let never = rig_never();
    assert_eq!(never.ship.press("G", None).unwrap_err().described(), "RuntimeError: game_window_not_in_front");
    never.ship.add_cleanup_key("G");
    assert!(never.ship.wait_focus(true).is_ok(), "a cleanup key waits and never raises");
}

fn rig_never() -> Rig {
    ship_rig(|options| {
        options.focus_wait = 0.6;
        options.focused = Some(Arc::new(|| false));
    })
}

#[test]
fn a_failed_capture_is_retried_then_given_up() {
    let tries = Arc::new(Mutex::new(0));
    let seen = tries.clone();
    let waits = Arc::new(Mutex::new(Vec::new()));
    let said = waits.clone();
    let rig = ship_rig(move |options| {
        options.frame = Arc::new(move || {
            *seen.lock().unwrap() += 1;
            if *seen.lock().unwrap() < 3 { Err(Exception::new("NativeCaptureError", "covered")) } else { Ok(RgbImage::new(8, 8)) }
        });
        options.on_wait = Some(Arc::new(move |reason: &str| said.lock().unwrap().push(reason.to_string())));
    });
    assert_eq!(rig.ship.capture(30.0).unwrap().width(), 8);
    assert_eq!(*tries.lock().unwrap(), 3);
    assert_eq!(*waits.lock().unwrap(), ["waiting_for_clear_game_window", "waiting_for_clear_game_window"]);
    let failing = ship_rig(|options| options.frame = Arc::new(|| Err(Exception::new("NativeCaptureError", "covered"))));
    assert_eq!(failing.ship.capture(0.6).unwrap_err().described(), "NativeCaptureError: covered");
}

#[test]
fn readings_come_from_this_very_image() {
    let rig = ship_rig(|_| {});
    let at = monotonic();
    let mut row = scene(&[("selected_target", json!({"present": true, "max_hp": 600})), ("hud_scale", json!({"scale": 0.865})),
                          ("ship_telemetry", json!({"energy_current": 250, "energy_max": 1000})), ("hull_current", json!(3000)),
                          ("hull_max", json!(5005))], at);
    assert_eq!(Value::Object(rig.ship.card(Some(&row))), json!({"present": true, "max_hp": 600}));
    assert_eq!(rig.ship.scale(Some(&row)), Some(0.865));
    assert_eq!(rig.ship.energy(Some(&row)), Some(0.25));
    assert!(rig.ship.hull_ok(Some(&row)) && !rig.ship.hull_lost(Some(&row)));
    row.fields.insert("hull_current".into(), FieldValue::new(json!(3000), at - 0.5).unwrap());
    assert_eq!(Ship::field(Some(&row), "hull_current"), None, "read in an older image");
    assert!(!rig.ship.hull_lost(Some(&row)));
    row.fields.insert("ship_telemetry".into(), FieldValue::new(json!({"energy_current": 250, "energy_max": 0}), at).unwrap());
    assert_eq!(rig.ship.energy(Some(&row)), None);
    assert!(rig.ship.card(None).is_empty());
}

/// test_spectris_farm.connection_lost_screen: black, a block of white text lines and a Close button.
fn connection_lost_screen() -> RgbImage {
    let (width, height) = (2650i64, 1883i64);
    let mut screen = RgbImage::new(width as u32, height as u32);
    let mut rect = |x0: i64, y0: i64, x1: i64, y1: i64, grey: u8| {
        for y in y0..=y1 {
            for x in x0..=x1 {
                screen.put_pixel(x as u32, y as u32, Rgb([grey, grey, grey]));
            }
        }
    };
    let (x, y) = (width / 2, height / 2);
    rect(x - 150, y - 160, x + 150, y - 130, 235);
    for row in 0..3 {
        rect(x - 380, y - 100 + 30 * row, x + 340, y - 92 + 30 * row, 220);
    }
    rect(x - 110, y + 150, x + 110, y + 185, 25);
    rect(x - 20, y + 162, x + 20, y + 172, 220);
    screen
}

#[test]
fn hud_watch_names_a_lost_connection_or_a_lost_hud_after_its_seconds() {
    let now = Arc::new(Mutex::new(100.0));
    let clock = now.clone();
    let mut watch = HudWatch::new(Some(1.0), Some(Arc::new(move || *clock.lock().unwrap())));
    let seen = scene(&[("hull_current", json!(5005))], 100.0);
    assert_eq!(watch.check(Some(&seen), None), None);
    *now.lock().unwrap() = 100.9;
    assert_eq!(watch.check(None, None), None, "fog hides the hull for moments");
    *now.lock().unwrap() = 102.6;
    let lost: Frame = Arc::new(|| Ok(connection_lost_screen()));
    assert_eq!(watch.check(None, Some(&lost)).unwrap(), "game_disconnected: own-ship hull unread for 3 s");
    let refused: Frame = Arc::new(|| Err(Exception::runtime("not in front")));
    assert_eq!(watch.check(None, Some(&refused)).unwrap(), "hud_lost: own-ship hull unread for 3 s");
    // Unread from the first look on: the clock starts there.
    let mut fresh = HudWatch::new(Some(1.0), Some(Arc::new(move || *now.lock().unwrap())));
    assert_eq!(fresh.check(None, Some(&lost)), None);
    assert_eq!(HudWatch::new(None, None).seconds, 60.0);
}
