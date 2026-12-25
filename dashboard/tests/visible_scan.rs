//! `tests/test_visible_scan.py` (the pass and `next_candidate`) and test_hud_scale's scene
//! recognizer case: bounded visible scan decisions, cancellation and view guards with fake input.

#[path = "support/fake_dispatcher.rs"]
mod fake_dispatcher;

use bsgo::diagnostics::FrameSource;
use bsgo::exception::Exception;
use bsgo::input::{ActionRecord, RecordingInputBackend};
use bsgo::recognition::{RecognitionResult, Recognizer, Sample, Source};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use bsgo::visible_scan_probe::*;
use fake_dispatcher::FakeDispatcher;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const PROFILE: &str = "largehud-20261003";

struct Pixel {
    sequence: u64,
    at: f64,
    values: Map<String, Value>,
    view_changed: bool,
    clicked: bool,
    scanned: bool,
    marker_hidden: bool,
}

impl Sample for Pixel {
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
        Ok(RgbImage::from_pixel(4, 3, image::Rgb([(self.sequence % 256) as u8; 3])))
    }
    fn diagnostic_source(&self) -> FrameSource {
        FrameSource::Native { width: 4, height: 3, rgb: Arc::from(vec![(self.sequence % 256) as u8; 36]) }
    }
}

/// The test's SceneSource: its flags change as the fake dispatcher delivers input.
struct World {
    sequence: u64,
    clicked: bool,
    /// Debris: clicks never select anything.
    ignore_clicks: bool,
    scanned: bool,
    closed: bool,
    nonasteroid: bool,
    distance: Value,
    view_changed: bool,
    /// ChangingSource: the view turns once a click is delivered.
    click_turns_view: bool,
    energy: i64,
    scan_frames: u64,
    hide_scan_marker: bool,
    scan_fails: u32,
    /// `withhold_clicks`: so many clicks the click guard refuses (live: a stale image).
    withhold_clicks: u32,
    /// Sequences of frames the HUD reader could not read (no hull).
    unread: std::ops::Range<u64>,
}

impl Default for World {
    fn default() -> Self {
        World { sequence: 0, clicked: false, ignore_clicks: false, scanned: false, closed: false, nonasteroid: false,
                distance: json!(800), view_changed: false, click_turns_view: false, energy: 827, scan_frames: 0,
                hide_scan_marker: false, scan_fails: 0, withhold_clicks: 0, unread: 0..0 }
    }
}

struct SceneSource(Arc<Mutex<World>>);

impl Source for SceneSource {
    type Item = Pixel;
    fn next_sample(&mut self, stop: &Event) -> Result<Option<Pixel>, String> {
        if stop.wait(Some(0.04)) {
            return Ok(None);
        }
        let mut w = self.0.lock().unwrap();
        if w.click_turns_view && w.clicked {
            w.view_changed = true;
        }
        w.sequence += 1;
        let clicked = w.clicked && !w.ignore_clicks;
        let mut values = json!({"speed": 0, "hull_current": 5000, "hull_max": 5000,
            "asteroid_selected": clicked && !w.nonasteroid, "target_identity": "asteroid:hp:3900", "target_max_hp": 3900,
            "target_portrait": vec![2; 144], "distance": w.distance, "ship_telemetry": {"energy_current": w.energy}});
        if w.unread.contains(&w.sequence) {
            values.as_object_mut().unwrap().remove("hull_current");
        }
        if w.scanned {
            w.scan_frames += 1;
        }
        Ok(Some(Pixel { sequence: w.sequence, at: bsgo::clock::monotonic(), values: values.as_object().unwrap().clone(),
                        view_changed: w.view_changed, clicked, scanned: w.scanned,
                        marker_hidden: w.scanned && w.hide_scan_marker && w.scan_frames <= 2 }))
    }

    fn close(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().closed = true;
        Ok(())
    }
}

fn recognize(sample: &Pixel) -> Result<RecognitionResult, String> {
    let fields: IndexMap<String, FieldValue> = sample.values.iter()
        .map(|(k, v)| (k.clone(), FieldValue::new(v.clone(), sample.at).unwrap())).collect();
    Ok(RecognitionResult { frame_size: (2560, 1440), fields, healthy: true, reason: None })
}

/// The test's SceneReader, with its subclasses' knobs.
#[derive(Clone, Default)]
struct Reader {
    drift: u64,
    marker_drift: i64,
    candidates: Option<Vec<Point>>,
}

struct SceneReader {
    reader: Reader,
    recognizer: Mutex<Recognizer<Pixel>>,
    scenes: Mutex<HashMap<u64, Scene>>,
}

impl SceneRecognizer<Pixel> for SceneReader {
    fn recognize(&self, sample: &Pixel) -> Result<RecognitionResult, String> {
        let shift = self.reader.marker_drift * sample.sequence as i64;
        let fill = if sample.view_changed { 255 } else { (sample.sequence * self.reader.drift).min(255) as u8 };
        let scene = Scene {
            candidates: self.reader.candidates.clone().unwrap_or_else(|| vec![Point::new(500, 500)]),
            dialog: bsgo::dialogs::Dialog::Closed, fingerprint: Some(vec![fill; 14400]),
            marker: (sample.clicked && !sample.marker_hidden).then_some((475 + shift, 475 + shift, 525 + shift, 525 + shift)),
            scan_state: if sample.scanned { "scanned" } else { "unknown" }.into(),
            resource: sample.scanned.then(|| "Water".to_string()),
        };
        self.scenes.lock().unwrap().insert(sample.sequence, scene);
        (self.recognizer.lock().unwrap())(sample)
    }

    fn scene_for(&self, snapshot: &Snapshot) -> Option<Scene> {
        self.scenes.lock().unwrap().get(&snapshot.acquisition_sequence).cloned()
    }
}

fn points(spec: &[(i64, i64)]) -> Option<Vec<Point>> {
    Some(spec.iter().map(|&(x, y)| Point::new(x, y)).collect())
}

fn two_rocks() -> Reader {
    Reader { candidates: points(&[(500, 500), (900, 300)]), ..Reader::default() }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run {
    result: Map<String, Value>,
    world: Arc<Mutex<World>>,
}

impl Run {
    fn progress(&self) -> &Value {
        &self.result["visible_scan"]
    }
    fn rows(&self) -> &Vec<Value> {
        self.progress()["rows"].as_array().unwrap()
    }
    fn row(&self) -> &Value {
        &self.rows()[0]
    }
    fn count(&self, name: &str) -> i64 {
        self.progress()[name].as_i64().unwrap()
    }
    fn reason(&self) -> &str {
        self.result["reason"].as_str().unwrap()
    }
    fn all_shut_down(&self) -> bool {
        self.result["shutdown"].as_object().unwrap().values().all(|v| v == &json!(true))
    }
}

/// `run_pass`: `confirm` defaults on here, as in the Python helper.
fn run_pass(world: World, reader: Reader, cancel_click: bool, configure: impl FnOnce(&mut VisibleScanOptions)) -> Run {
    let scratch = Scratch(std::env::temp_dir().join(format!("bsgo-visible-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let cancel = scratch.0.join("cancel");
    let world = Arc::new(Mutex::new(world));
    let observed = (world.clone(), cancel.clone());
    let factory: DispatcherFactory = Arc::new(move |backend: Arc<RecordingInputBackend>, _journal| {
        let (world, cancel) = observed.clone();
        let withholding = world.clone();
        backend.add_delivery_gate(Arc::new(move |record: &ActionRecord| {
            let mut w = withholding.lock().unwrap();
            if record.kind == "mouse_click" && w.withhold_clicks > 0 {
                w.withhold_clicks -= 1;
                return false;
            }
            true
        }), Arc::new(move |record: &ActionRecord, outcome: &str| {
            if outcome != "injected" {
                return;
            }
            let mut w = world.lock().unwrap();
            if record.kind == "mouse_click" {
                w.clicked = true;
                if cancel_click {
                    std::fs::write(&cancel, "").unwrap();
                }
            }
            if record.kind == "key_up" {
                // `scan_fails`: so many Z presses that the game ignores (live: low energy).
                if w.scan_fails > 0 {
                    w.scan_fails -= 1;
                } else {
                    w.scanned = true;
                }
            }
        }));
        Ok(FakeDispatcher::new(backend) as Arc<dyn Dispatcher>)
    });
    let source_world = world.clone();
    let mut options = VisibleScanOptions::new(PROFILE, "42:17", (2560, 1440),
                                              Some(json!({"context": {"layout": PROFILE}, "hull_max": 5000})));
    (options.safe_scene_assessed, options.scope, options.cancel_file, options.confirm) =
        (true, "synthetic".into(), Some(cancel.clone()), true);
    configure(&mut options);
    let scenes: SceneRecognizerFactory<Pixel> = Box::new(move |recognizer, _on_image| {
        Arc::new(SceneReader { reader, recognizer: Mutex::new(recognizer), scenes: Mutex::default() })
    });
    let result = run_visible_scan_pass(&scratch.0.join("run"), move || -> Result<SceneSource, Exception> { Ok(SceneSource(source_world)) },
        || -> Result<Recognizer<Pixel>, Exception> { Ok(Box::new(recognize)) }, &factory, scenes, options).unwrap();
    Run { result, world }
}

#[test]
fn select_verify_scan_once_and_record_color() {
    let run = run_pass(World::default(), Reader::default(), false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.count("clicks_sent"), 1);
    assert_eq!(run.count("scan_inputs_sent"), 1);
    assert_eq!(run.row()["resource"], "Water");
    assert!(run.all_shut_down());
    assert!(run.world.lock().unwrap().closed);
}

#[test]
fn a_pass_without_a_pinned_scene_scans() {
    // Auto-mine starts with one press and pins no scene; the live pass failed on it.
    let run = run_pass(World::default(), Reader::default(), false, |o| o.expected_scene = None);
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.count("scan_inputs_sent"), 1);
}

#[test]
fn nonasteroid_and_out_of_range_never_scan() {
    for (change, expected) in [("nonasteroid", "selection_unverified"), ("distance", "outside_scanner_range")] {
        let world = if change == "nonasteroid" { World { nonasteroid: true, ..World::default() } }
                    else { World { distance: json!(4500), ..World::default() } };
        let run = run_pass(world, Reader::default(), false, |_| {});
        assert_eq!(run.result["state"], "recorded", "{change}: {:?}", run.result);
        assert_eq!(run.count("scan_inputs_sent"), 0, "{change}");
        assert_eq!(run.row()["status"], expected, "{change}");
    }
}

#[test]
fn an_already_scanned_wanted_rock_read_off_its_marker_ends_the_pass() {
    // Live: Water rocks in a dark patch showed no tint, and were never mined.
    // Scanned earlier: the marker shows its Water icon once selected.
    let run = run_pass(World { scanned: true, ..World::default() }, two_rocks(), false, |o| {
        o.confirm = false;
        o.stop_when = Some(Box::new(|row| row["resource"] == "Water" && row["distance"].as_f64().unwrap() <= 1200.0));
    });
    assert_eq!(run.reason(), "wanted_rock_scanned");
    assert_eq!(run.row()["status"], "already_scanned");
    assert_eq!(run.count("scan_inputs_sent"), 0);
}

#[test]
fn proposals_near_a_click_that_selected_a_non_asteroid_are_skipped() {
    // Live in Hatir: 20 of 32 clicks of a pass fell on one planetoid's texture.
    let reader = Reader { candidates: points(&[(500, 500), (700, 520), (1500, 500)]), ..Reader::default() };
    let run = run_pass(World { nonasteroid: true, ..World::default() }, reader, false, |_| {});
    let clicked: Vec<&Value> = run.rows().iter().map(|row| &row["point"]).collect();
    assert_eq!(clicked, [&json!([500, 500]), &json!([1500, 500])], "the proposal beside the planetoid click is skipped");
}

#[test]
fn ten_clicks_in_a_row_that_select_nothing_end_the_pass() {
    // Live 2026-12-04 in Hatir: 32 clicks on tiny far rocks, 72 s, nothing selected.
    for (count, rows, reason) in [(15, 10, "nothing_selectable"), (9, 9, "visible_pass_complete")] {
        let specks: Vec<(i64, i64)> = (0..count).map(|i| (300 + 150 * (i % 12), 300 + 150 * (i / 12))).collect();
        let reader = Reader { candidates: points(&specks), ..Reader::default() };
        let world = World { ignore_clicks: true, distance: Value::Null, ..World::default() };
        let run = run_pass(world, reader, false, |o| {
            o.confirm = false;
            o.unchanged_after = 0.1;
        });
        assert_eq!(run.reason(), reason, "{:?}", run.result);
        assert_eq!(run.rows().len(), rows);
        assert!(run.rows().iter().all(|row| row["status"] == "selection_unverified"));
    }
}

#[test]
fn a_click_its_guard_withholds_is_tried_again_and_the_rock_scanned() {
    // Live: recognition at 2 s a frame let the image go stale between pointer move and
    // press; the withheld click ended scan_field as input_not_delivered.
    let run = run_pass(World { withhold_clicks: 2, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    let statuses: Vec<&Value> = run.rows().iter().map(|row| &row["status"]).collect();
    assert_eq!(statuses, ["click_withheld", "click_withheld", "scan_color_observed"]);
    assert!(run.rows().iter().all(|row| row["point"] == json!([500, 500])));
    assert_eq!(run.count("scan_inputs_sent"), 1);
}

#[test]
fn clicks_withheld_every_time_end_the_pass_as_nothing_selectable() {
    let run = run_pass(World { withhold_clicks: 99, ..World::default() }, Reader::default(), false, |o| o.give_up_after = 3);
    assert_eq!((run.result["state"].as_str(), run.reason()), (Some("recorded"), "nothing_selectable"), "{:?}", run.result);
    let statuses: Vec<&Value> = run.rows().iter().map(|row| &row["status"]).collect();
    assert_eq!(statuses, ["click_withheld"; 3]);
    assert_eq!(run.count("scan_inputs_sent"), 0);
}

#[test]
fn stop_after_click_suppresses_z_and_drains() {
    let run = run_pass(World::default(), Reader::default(), true, |_| {});
    assert_eq!(run.result["cancel_requested"], true);
    assert_eq!(run.count("scan_inputs_sent"), 0);
    assert!(run.all_shut_down());
}

#[test]
fn a_view_turned_by_the_click_gives_that_rock_up_and_the_pass_goes_on() {
    // Live: clicks on unselectable debris steered the ship; each turn ended the pass.
    let run = run_pass(World { click_turns_view: true, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!(run.reason(), "visible_pass_complete", "{:?}", run.result);
    assert_eq!(run.count("scan_inputs_sent"), 0);
    assert_eq!(run.count("view_settles"), 1);
    assert_eq!(run.row()["status"], "view_turned_by_click");
}

#[test]
fn slow_drift_after_the_selecting_click_still_scans() {
    // Live 4K: the click turned the ship ~0.7 mean per frame, past 3 against the first frame.
    let run = run_pass(World::default(), Reader { drift: 2, ..Reader::default() }, false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.row()["status"], "scan_color_observed");
}

#[test]
fn marker_followed_while_the_view_turns() {
    // Live 4K: the turn moved the selected marker beyond 60 px of the clicked point.
    let run = run_pass(World::default(), Reader { drift: 1, marker_drift: 6, ..Reader::default() }, false, |_| {});
    assert_eq!(run.row()["status"], "scan_color_observed", "{:?}", run.result);
}

#[test]
fn points_learnt_earlier_are_not_clicked_and_far_rocks_get_no_z() {
    // Live: one rock at 1844 m got a Z in each of seven passes from the same spot.
    let run = run_pass(World::default(), two_rocks(), false, |o| {
        o.confirm = false;
        o.skip = vec![(900, 300)];
        o.scan_within = Some(600.0);
    });
    let clicked: Vec<&Value> = run.rows().iter().map(|row| &row["point"]).collect();
    assert_eq!(clicked, [&json!([500, 500])], "the learnt point is left");
    assert_eq!((&run.row()["status"], &run.row()["distance"]), (&json!("beyond_reach"), &json!(800)));
    assert_eq!(run.count("scan_inputs_sent"), 0);
}

#[test]
fn low_energy_still_presses_z() {
    // The user: Z is just a scan; no energy check comes first.
    let run = run_pass(World { energy: 70, ..World::default() }, Reader::default(), false, |o| o.confirm = false);
    assert_eq!(run.count("scan_inputs_sent"), 1);
}

#[test]
fn z_again_until_the_scan_colour_shows_on_a_watched_rock() {
    // The user: press Z, see if the result is there, if not press Z again.
    let run = run_pass(World { scan_fails: 2, ..World::default() }, Reader::default(), false, |o| {
        o.confirm = false;
        o.colour_within = Some(1200.0);
    });
    assert_eq!((&run.row()["status"], &run.row()["z"]), (&json!("scan_color_observed"), &json!(3)));
    assert_eq!(run.count("scan_inputs_sent"), 3);
}

#[test]
fn z_is_pressed_three_times_at_most() {
    let run = run_pass(World { scan_fails: 9, ..World::default() }, Reader::default(), false, |o| {
        o.confirm = false;
        o.colour_within = Some(1200.0);
    });
    assert_eq!((&run.row()["status"], &run.row()["z"]), (&json!("scan_sent_result_unverified"), &json!(3)));
}

#[test]
fn a_few_unreadable_frames_are_skipped_and_the_rock_scanned() {
    // Live 2026-12-13 in Hatir: one frame without a readable hull (the HUD factor misread)
    // ended three passes after 1, 2 and 5 clicks.
    let run = run_pass(World { unread: 4..10, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.count("scan_inputs_sent"), 1);
    assert_eq!(run.row()["resource"], "Water");
}

#[test]
fn a_hull_unread_for_over_2_s_still_ends_the_pass() {
    let run = run_pass(World { unread: 4..1_000_000, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!((run.result["state"].as_str(), run.reason()), (Some("blocked"), "fresh_stopped_scene_with_half_hull_required"),
               "{:?}", run.result);
    assert_eq!(run.count("scan_inputs_sent"), 0);
}

#[test]
fn scan_animation_can_hide_marker_without_aborting_the_pass() {
    let run = run_pass(World { hide_scan_marker: true, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.count("scan_inputs_sent"), 1);
    assert_eq!(run.row()["resource"], "Water");
}

#[test]
fn an_unscanned_selected_asteroid_is_scanned_first_even_with_no_proposals() {
    // Live, by the Exrun outpost the proposals were ships and structures; the selected rock was skipped.
    let reader = Reader { candidates: Some(vec![]), ..Reader::default() };
    let run = run_pass(World { clicked: true, ..World::default() }, reader, false, |_| {});
    assert_eq!(run.count("scan_inputs_sent"), 1);
    assert_eq!(run.row()["resource"], "Water");
}

#[test]
fn a_wanted_rock_ends_the_pass_at_once() {
    let run = run_pass(World::default(), two_rocks(), false, |o| {
        o.stop_when = Some(Box::new(|row| row["resource"] == "Water" && row["distance"].as_f64().unwrap() <= 817.0));
    });
    assert_eq!(run.reason(), "wanted_rock_scanned");
    assert_eq!(run.count("clicks_sent"), 1);
}

#[test]
fn without_confirmation_a_rock_in_firing_range_still_shows_its_colour_and_ends_the_pass() {
    // Live in Hatir: passes scanned 11 rocks in range, saw no colour and ran to 32 clicks.
    let run = run_pass(World::default(), two_rocks(), false, |o| {
        o.confirm = false;
        o.colour_within = Some(1200.0);
        o.stop_when = Some(Box::new(|row| row["resource"] == "Water" && row["distance"].as_f64().unwrap() <= 1200.0));
    });
    assert_eq!(run.reason(), "wanted_rock_scanned");
    assert_eq!(run.row()["status"], "scan_color_observed");
    assert_eq!(run.count("clicks_sent"), 1);
}

#[test]
fn without_confirmation_one_new_reading_is_enough_and_z_does_not_wait() {
    // Live, the waits took 3.5 s before Z and 5.7 s after it per scanned rock.
    let started = Instant::now();
    let run = run_pass(World::default(), two_rocks(), false, |o| o.confirm = false);
    assert_eq!(run.count("scan_inputs_sent"), 1);
    assert_eq!(run.row()["status"], "scan_sent_result_unverified");
    assert!(started.elapsed().as_secs_f64() < 6.0, "no 6 s wait for the colour");
}

#[test]
fn known_scanned_selection_is_recorded_without_input() {
    let run = run_pass(World { clicked: true, scanned: true, ..World::default() }, Reader::default(), false, |_| {});
    assert_eq!(run.result["state"], "recorded", "{:?}", run.result);
    assert_eq!(run.count("clicks_sent"), 0);
    assert_eq!(run.count("scan_inputs_sent"), 0);
    assert_eq!(run.row()["status"], "already_scanned");
}

#[test]
fn an_unassessed_or_unsupported_view_is_refused_before_any_run() {
    let base = || VisibleScanOptions::new(PROFILE, "42:17", (2560, 1440), None);
    for (name, options) in [("unassessed", base()),
                            ("small", VisibleScanOptions { safe_scene_assessed: true, ..VisibleScanOptions::new(PROFILE, "42:17", (1920, 1080), None) }),
                            ("not 16:9", VisibleScanOptions { safe_scene_assessed: true, ..VisibleScanOptions::new(PROFILE, "42:17", (2560, 1600), None) }),
                            ("scope", VisibleScanOptions { safe_scene_assessed: true, scope: "live".into(), ..base() })] {
        let factory: DispatcherFactory = Arc::new(|backend, _| Ok(FakeDispatcher::new(backend) as Arc<dyn Dispatcher>));
        let refused = run_visible_scan_pass(&std::env::temp_dir().join("bsgo-visible-refused"),
            || -> Result<SceneSource, Exception> { panic!("no source for a refused pass") },
            || -> Result<Recognizer<Pixel>, Exception> { panic!("no recognizer for a refused pass") },
            &factory, visible_scene_recognizer(), options).unwrap_err();
        assert_eq!(refused.described(), "ValueError: assessed_native_stopped_view_required", "{name}");
    }
}

#[test]
fn clicks_spread_over_the_view_and_skip_a_far_cluster() {
    // Live: the largest proposals were one clump at 4.5-5.2 km.
    let clump: Vec<Point> = (0..5).map(|i| Point::new(2000 + i * 40, 500)).collect();
    let spread = [Point::new(400, 900), Point::new(1200, 1200)];
    let candidates: Vec<Point> = clump.iter().chain(spread.iter()).cloned().collect();
    let first = next_candidate_default(&candidates, &[], &[], &[]).unwrap();
    assert_eq!((first.x, first.y), (2000, 500));
    let second = next_candidate_default(&candidates, std::slice::from_ref(&first), &[], &[]).unwrap();
    assert_eq!((second.x, second.y), (400, 900), "the farthest from what was clicked");
    // The first read beyond scanner range: its neighbours are skipped.
    let after = next_candidate_default(&candidates, &[first.clone(), second], std::slice::from_ref(&first), &[]).unwrap();
    assert_eq!((after.x, after.y), (1200, 1200));
    assert!(next_candidate_default(&clump, &clump[..1], &clump[..1], &[]).is_none());
    assert!(next_candidate_default(&[], &[], &[], &[]).is_none());
}

#[test]
fn equally_far_proposals_go_in_their_given_order() {
    // Python's max() keeps the first of equals.
    let candidates = [Point::new(100, 500), Point::new(900, 500)];
    let next = next_candidate_default(&candidates, &[Point::new(500, 500)], &[], &[]).unwrap();
    assert_eq!((next.x, next.y), (100, 500));
}

#[test]
fn nearness_is_measured_in_native_pixels() {
    let scene = Scene { candidates: vec![], dialog: bsgo::dialogs::Dialog::Closed, fingerprint: None, marker: Some((1724, 1121, 1797, 1178)),
                        scan_state: "unknown".into(), resource: None };
    let centre = Point { x: 1760, y: 1150, unit: 1.5, selected: false };
    assert!(marker_matches(&scene, &mut Point { x: 1760 + 85, ..centre.clone() }, false));
    assert!(!marker_matches(&scene, &mut Point { x: 1760 + 95, ..centre.clone() }, false));
    let mut followed = Point { x: 1770, ..centre.clone() };
    assert!(marker_matches(&scene, &mut followed, true));
    // The centre (1760.5, 1149.5) rounds half to even, as Python's round() does.
    assert_eq!((followed.x, followed.y), (1760, 1150));
    assert!(!marker_matches(&Scene { marker: None, ..scene }, &mut centre.clone(), false));
}

#[test]
fn scene_recognizer_pairs_4k_label_with_a_clicked_rock() {
    use bsgo::hud_scale::HudScaleTracker;
    use bsgo::native_capture::{NativeFrame, WindowGeometry};
    use bsgo::startup_layout::{PROFILE as LARGE, StartupHudRecognizer};
    let pixels = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/hud_scale/oct25-4k-asteroid-selected.png");
    let mut reader = StartupHudRecognizer::new((3840, 2160), LARGE, Box::new(|| true), Some(Arc::new(HudScaleTracker::default())))
        .unwrap();
    let scenes = VisibleSceneRecognizer::<NativeFrame>::new(Box::new(move |frame: &NativeFrame| reader.recognize(frame)), None);
    let geometry = WindowGeometry::new(1, 2, "scaled fixture", (pixels.width() as i32, pixels.height() as i32), (0, 0));
    for sequence in 1..4 {
        let frame = NativeFrame::new(sequence, 1, LARGE, bsgo::clock::monotonic(), pixels.width(), pixels.height(),
                                     pixels.as_raw().clone(), geometry.clone()).unwrap();
        scenes.recognize(&frame).unwrap();
    }
    let scene = scenes.last_scene().unwrap();
    // A solo frame's factor (1.2961 here) moves the box by a pixel or two.
    let b = scene.marker.unwrap();
    let expected = (1724, 1121, 1797, 1178);
    assert!([(b.0, expected.0), (b.1, expected.1), (b.2, expected.2), (b.3, expected.3)].iter().all(|(a, e)| (a - e).abs() <= 3),
            "{b:?}");
    // Nearness is measured in native px: 60 native px is 90 px on this frame.
    let centre = Point { x: 1760, y: 1150, unit: 1.5, selected: false };
    assert!(marker_matches(&scene, &mut Point { x: 1760 + 85, ..centre.clone() }, false));
    assert!(!marker_matches(&scene, &mut Point { x: 1760 + 95, ..centre }, false));
}
