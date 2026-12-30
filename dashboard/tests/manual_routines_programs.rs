//! manual_routines: the routines that run a program (npc_fight, spectris_farm, ship_change,
//! gear_change, ui_probe, travel, auto_mine) dispatched through GuardedManualRoutines on fake input, and
//! bring_game_forward on a window this test creates (never the game).
//!
//! test_npc_fight.test_a_stop_after_guns_on_still_delivers_the_off_press is here.

#[path = "support/key_dispatcher.rs"]
mod key_dispatcher;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "support/owned_window.rs"]
mod owned_window;


use bsgo::input::ActionRecord;
use bsgo::manual_assist::{RunArgs, Runner, SnapshotProvider};
use bsgo::manual_routines::{GuardedManualRoutines, RoutinesOptions};
use bsgo::recognition::{Sample, Source};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use image::RgbImage;
use indexmap::IndexMap;
use key_dispatcher::KeyDispatcher;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Scratch {
    let path = std::env::temp_dir().join(format!("bsgo-routine-programs-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&path).unwrap();
    Scratch(path)
}

const PROFILE: &str = "largehud-20261003";

fn point(slot: i64) -> (i64, i64) {
    (300 + slot, 200 + slot)
}

/// test_npc_fight.SquadScene: squadmates' buttons at fixed points; a click selects that
/// squadmate's target.
struct SquadScene {
    targets: BTreeMap<i64, Value>,
    selected: Option<i64>,
    sequence: u64,
    clicks: Vec<i64>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl SquadScene {
    fn click(&mut self, at: (i64, i64)) {
        if let Some(slot) = (1..10).find(|slot| point(*slot) == at) {
            self.selected = Some(slot);
            self.clicks.push(slot);
        }
    }

    fn snapshot(&mut self) -> Snapshot {
        self.sequence += 1;
        let at = bsgo::clock::monotonic();
        let card = self.selected.and_then(|s| self.targets.get(&s)).cloned();
        let buttons: Vec<Value> = self.targets.keys().map(|s| json!({"slot": s, "point": [point(*s).0, point(*s).1]})).collect();
        let mut fields = IndexMap::new();
        fields.insert("squad_targets".into(), FieldValue::new(json!({"buttons": buttons, "reason": null}), at).unwrap());
        fields.insert("distance".into(), match &card {
            Some(card) => FieldValue::new(card["distance"].clone(), at).unwrap(),
            None => FieldValue::invalid(at, Some("unreadable")).unwrap(),
        });
        fields.insert("asteroid_selected".into(), FieldValue::new(json!(false), at).unwrap());
        fields.insert("selected_target".into(), FieldValue::new(card.unwrap_or(json!({"present": null})), at).unwrap());
        fields.insert("hull_current".into(), FieldValue::new(json!(5005), at).unwrap());
        fields.insert("hull_max".into(), FieldValue::new(json!(5005), at).unwrap());
        fields.insert("hud_scale".into(), FieldValue::new(json!({"scale": 1.0}), at).unwrap());
        Snapshot::new(self.sequence, 1, self.sequence, at, at, PROFILE, (2560, 1440), fields)
    }
}

/// A capture that is always one blank 2560 x 1440 frame.
struct Blank;

struct BlankSample(u64);

impl Sample for BlankSample {
    fn layout(&self) -> &str {
        PROFILE
    }
    fn acquired_at(&self) -> f64 {
        bsgo::clock::monotonic()
    }
    fn session_epoch(&self) -> u64 {
        1
    }
    fn acquisition_sequence(&self) -> u64 {
        self.0
    }
    fn window_id(&self) -> String {
        "1:2".into()
    }
    fn image(&self) -> Result<RgbImage, String> {
        Ok(RgbImage::new(2560, 1440))
    }
    fn diagnostic_source(&self) -> bsgo::diagnostics::FrameSource {
        bsgo::diagnostics::FrameSource::Native { width: 1, height: 1, rgb: Arc::from(vec![0u8; 3]) }
    }
}

impl Source for Blank {
    type Item = BlankSample;
    fn next_sample(&mut self, _stop: &Event) -> Result<Option<BlankSample>, String> {
        Ok(Some(BlankSample(1)))
    }
}

type Made = Arc<Mutex<Vec<Arc<KeyDispatcher>>>>;

fn factory(on_click: Option<key_dispatcher::OnClick>) -> (DispatcherFactory, Made) {
    let made: Made = Arc::default();
    let kept = made.clone();
    let factory: DispatcherFactory = Arc::new(move |backend, _journal| {
        let dispatcher = KeyDispatcher::new(backend, on_click.clone(), Arc::default());
        lock(&kept).push(dispatcher.clone());
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    (factory, made)
}

fn routines(factory: DispatcherFactory, observe: Option<SnapshotProvider>, capture: bool) -> GuardedManualRoutines<Blank> {
    let mut options = RoutinesOptions::new(factory, PROFILE, "1:2", (2560, 1440));
    options.scope = "synthetic".into();
    options.snapshot_provider = observe;
    if capture {
        options.source_factory = Some(Arc::new(|_interval| Ok(Blank)));
    }
    GuardedManualRoutines::new(options).unwrap()
}

type OnDelivery = Arc<dyn Fn(&ActionRecord, &str) + Send + Sync>;

fn args(directory: &Path, assessment: Value, on_delivery: OnDelivery, may_deliver: Arc<dyn Fn() -> bool + Send + Sync>,
        progress: &Arc<Mutex<Vec<PathBuf>>>) -> RunArgs {
    let went = progress.clone();
    RunArgs { output: directory.join("run"), cancel_file: directory.join("cancel"), expected_target: None, assessment,
              on_progress: Arc::new(move |path: &Path| lock(&went).push(path.to_path_buf())), on_delivery, may_deliver }
}

fn quiet() -> OnDelivery {
    Arc::new(|_record: &ActionRecord, _outcome: &str| {})
}

fn always() -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(|| true)
}

#[test]
fn a_stop_after_guns_on_still_delivers_the_off_press() {
    let directory = scratch();
    let cancel = directory.0.join("cancel");
    let stopped = Arc::new(AtomicBool::new(false));
    let scene = Arc::new(Mutex::new(SquadScene {
        targets: BTreeMap::from([(2, json!({"present": true, "kind": null, "current_hp": 2000, "max_hp": 2000, "distance": 900}))]),
        selected: None, sequence: 0, clicks: Vec::new() }));
    let clicked = scene.clone();
    let (factory, made) = factory(Some(Arc::new(move |at| lock(&clicked).click(at))));
    let observed = scene.clone();
    let observe: SnapshotProvider = Arc::new(move || Ok(Some(Arc::new(lock(&observed).snapshot()))));
    let mut runner = routines(factory, Some(observe), false);
    // No slots: the loop keeps its own on/off record (this scene draws no weapon slots).
    (runner.gun_slots, runner.rocket_slots) = (Vec::new(), Vec::new());
    let (stop, stop_file) = (stopped.clone(), cancel.clone());
    let delivered: OnDelivery = Arc::new(move |record: &ActionRecord, outcome: &str| {
        if record.key.as_deref() == Some("G") && record.kind == "key_down" && outcome == "injected" {
            stop.store(true, Ordering::SeqCst); // F8 lands while the guns are on
            std::fs::write(&stop_file, "explicit stop: stop everything (F8)").unwrap();
        }
    });
    let gate = stopped.clone();
    let progress = Arc::default();
    let result = runner.run("npc_fight", args(&directory.0, json!({}), delivered, Arc::new(move || !gate.load(Ordering::SeqCst)),
                                              &progress)).unwrap();
    assert_eq!(lock(&made).last().unwrap().keys(), ["click", "G", "G"], "{result}");
    assert_eq!(lock(&scene).clicks, [2]);
    assert_eq!(result["guns_left_on"], false);
    assert_eq!(result["cancel_requested"], true);
    assert_eq!(*lock(&progress), [directory.0.join("run").join("npc_fight")]);
    let stop: Value = serde_json::from_str(&std::fs::read_to_string(directory.0.join("run").join("stop.json")).unwrap()).unwrap();
    assert_eq!(stop["stopped_by"], "explicit stop: stop everything (F8)");
}

#[test]
fn a_ui_probe_runs_through_the_routines_session_gate() {
    let directory = scratch();
    let (factory, made) = factory(None);
    let observe: SnapshotProvider = Arc::new(|| Ok(Some(Arc::new(key_dispatcher::snapshot(Some(5005), Some(5005))))));
    let runner = routines(factory, Some(observe), true);
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = seen.clone();
    let on_delivery: OnDelivery = Arc::new(move |record: &ActionRecord, outcome: &str| {
        lock(&kept).push(format!("{} {} {outcome}", record.kind, record.key.clone().unwrap_or_default()));
    });
    let progress = Arc::default();
    let result = runner.run("ui_probe", args(&directory.0, json!({"steps": [{"key": "Escape"}]}), on_delivery, always(), &progress))
        .unwrap();
    assert_eq!((&result["state"], &result["reason"]), (&json!("recorded"), &json!("probed")), "{result}");
    assert_eq!(result["frames"], json!(["00-start.png", "01-key.png"]));
    assert_eq!(lock(&made)[0].keys(), ["Escape"]);
    assert_eq!(*lock(&seen), ["key_down Escape injected", "key_up Escape injected"]);
    assert_eq!(*lock(&progress), [directory.0.join("run").join("ui_probe")]);
    assert!(directory.0.join("run").join("stop.json").exists());
}

#[test]
fn a_stopped_session_sends_no_ui_probe_key() {
    let directory = scratch();
    let (factory, made) = factory(None);
    let observe: SnapshotProvider = Arc::new(|| Ok(Some(Arc::new(key_dispatcher::snapshot(Some(5005), Some(5005))))));
    let runner = routines(factory, Some(observe), true);
    let progress = Arc::default();
    let result = runner.run("ui_probe", args(&directory.0, json!({"steps": [{"key": "Escape"}]}), quiet(), Arc::new(|| false), &progress))
        .unwrap();
    assert_eq!(lock(&made)[0].keys(), Vec::<String>::new(), "{result}");
    assert_ne!(result["reason"], "probed");
}

#[test]
fn each_program_routine_needs_its_assessment_and_sends_nothing_without_it() {
    let directory = scratch();
    let (factory, made) = factory(None);
    let runner = routines(factory, None, false);
    for (name, missing) in [("ship_change", "ship"), ("gear_change", "ship"), ("ui_probe", "steps"), ("travel", "sector"), ("fly_to", "spot")] {
        assert!(runner.supports(name), "{name}");
        let progress = Arc::default();
        let refused = runner.run(name, args(&directory.0, json!({}), quiet(), always(), &progress)).unwrap_err();
        assert_eq!(refused.described(), format!("KeyError: '{missing}'"), "{name}");
        assert_eq!(*lock(&progress), [directory.0.join("run").join(name)], "{name}");
    }
    let progress = Arc::default();
    let refused = runner.run("gear_change", args(&directory.0, json!({"ship": "Hel"}), quiet(), always(), &progress)).unwrap_err();
    assert_eq!(refused.described(), "KeyError: 'ops'");
    let refused = runner.run("travel", args(&directory.0, json!({"sector": "Nowhere"}), quiet(), always(), &progress)).unwrap_err();
    assert_eq!(refused.described(), "ValueError: sector_unknown: Nowhere");
    let refused = runner.run("fly_to", args(&directory.0, json!({"spot": "nowhere"}), quiet(), always(), &progress)).unwrap_err();
    assert_eq!(refused.described(), "ValueError: spot_unknown: nowhere");
    let refused = runner.run("ship_change", args(&directory.0, json!({"ship": "Galactica"}), quiet(), always(), &progress)).unwrap_err();
    assert_eq!(refused.described(), "ValueError: unknown ship: Galactica");
    assert!(lock(&made).is_empty(), "no dispatcher, no input");
}

#[test]
fn a_spectris_farm_refuses_an_unknown_prey_before_any_input() {
    let directory = scratch();
    let (factory, made) = factory(None);
    let runner = routines(factory, None, false);
    assert!(runner.supports("spectris_farm"));
    let progress = Arc::default();
    let refused = runner.run("spectris_farm", args(&directory.0, json!({"targets": ["Drones"], "prey": "green"}), quiet(), always(),
                                                   &progress)).unwrap_err();
    assert_eq!(refused.described(), "ValueError: targets");
    assert_eq!(*lock(&progress), [directory.0.join("run").join("spectris_farm")]);
    assert!(lock(&made).is_empty());
}

#[test]
fn auto_mine_is_offered_where_the_visible_scan_is() {
    let (factory, _) = factory(None);
    assert!(routines(factory.clone(), None, false).supports("auto_mine"), "2560 x 1440");
    let mut small = RoutinesOptions::<Blank>::new(factory, PROFILE, "1:2", (1920, 1080));
    small.scope = "synthetic".into();
    assert!(!GuardedManualRoutines::new(small).unwrap().supports("auto_mine"), "under 2560 wide");
}

#[test]
fn auto_mine_runs_run_mining_with_the_assessment_and_the_mining_loadout() {
    let directory = scratch();
    let (factory, made) = factory(None);
    let observe: SnapshotProvider = Arc::new(|| Ok(Some(Arc::new(key_dispatcher::snapshot(Some(5005), Some(5005))))));
    let runner = routines(factory, Some(observe), true);
    std::fs::write(directory.0.join("cancel"), "explicit stop: test").unwrap();
    let progress = Arc::default();
    let result = runner.run("auto_mine", args(&directory.0, json!({"resources": ["Water"]}), quiet(), always(), &progress)).unwrap();
    assert_eq!(*lock(&progress), [directory.0.join("run").join("mining")]);
    assert_eq!((&result["state"], &result["reason"], &result["stopped_by"]), (&json!("recorded"), &json!("stopped"), &json!("explicit stop: test")),
               "{result}");
    assert_eq!(result["resources_enabled"], json!(["Water"]));
    // Loadout's mining ranges and laser slots; the brake at the optimal range.
    let limits = &result["loop"]["limits"];
    assert_eq!((&limits["fire_on"], &limits["stop_at"], &limits["brake_at"]), (&json!(844.4), &json!(717.8), &json!(844.4)));
    assert_eq!(limits["laser_slots"], json!([2, 3, 4, 5, 6, 7]));
    assert_eq!(result["shutdown"]["input_idle"], json!(true));
    assert!(!lock(&made).is_empty(), "the gated dispatcher was made");
}

#[test]
fn bring_game_forward_does_nothing_outside_the_native_scope_or_without_a_window() {
    let (factory, _) = factory(None);
    let runner = routines(factory.clone(), None, false);
    assert!(runner.has("bring_game_forward"));
    assert!(runner.bring_game_forward(&Arc::new(Event::new())), "synthetic: nothing to bring forward");
    let mut options = RoutinesOptions::<Blank>::new(factory, PROFILE, "no-window", (2560, 1440));
    options.scope = "native".into();
    let native = GuardedManualRoutines::new(options).unwrap();
    assert!(!native.bring_game_forward_within(&Event::new(), 0.5), "an unreadable window id");
}

#[cfg(windows)]
mod desktop {
    use super::*;
    use bsgo::manual_routines::{FORWARD_SPOTS, forward_spot};
    use owned_window::{OwnedWindow, screen};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    /// The client's screen origin and size.
    fn client(window: &OwnedWindow) -> ((i32, i32), (i32, i32)) {
        let (mut rect, mut origin) = (Default::default(), POINT { x: 0, y: 0 });
        // SAFETY: geometry queries on our own window.
        unsafe {
            GetClientRect(window.handle(), &mut rect).unwrap();
            assert!(ClientToScreen(window.handle(), &mut origin).as_bool());
        }
        ((origin.x, origin.y), (rect.right, rect.bottom))
    }

    fn spot(window: &OwnedWindow, index: usize) -> (i32, i32) {
        let ((left, top), (width, height)) = client(window);
        let (fx, fy) = FORWARD_SPOTS[index];
        (left + (width as f64 * fx) as i32, top + (height as f64 * fy) as i32)
    }

    #[test]
    fn the_click_spot_is_the_first_one_where_the_game_itself_is_under_the_cursor() {
        let _screen = screen();
        // OwnedWindow takes physical coordinates. Match click_forward's DPI context when
        // measuring the game and positioning the popup, including on a scaled desktop.
        bsgo::native_capture::Win32.dpi_context(|| {
            check_forward_spot();
            Ok(())
        }).unwrap();
    }

    fn check_forward_spot() {
        let game = OwnedWindow::open("bsgo-forward-game", (60, 60), (500, 360));
        assert_eq!(forward_spot(game.hwnd), Some((FORWARD_SPOTS[0], spot(&game, 0))));
        // A popup over the top middle: that spot would click the popup, so the next one is used.
        let first = spot(&game, 0);
        let popup = OwnedWindow::open("bsgo-forward-popup", (first.0 - 30, first.1 - 30), (60, 60));
        assert_eq!(forward_spot(game.hwnd), Some((FORWARD_SPOTS[1], spot(&game, 1))));
        drop(popup);
        assert_eq!(forward_spot(0x7fff_fff0), None, "no such window");
    }

    #[test]
    fn a_set_stop_ends_bring_game_forward_before_any_input() {
        let _screen = screen();
        let game = OwnedWindow::open("bsgo-forward-stopped", (60, 60), (400, 300));
        let (factory, _) = factory(None);
        let mut options = RoutinesOptions::<Blank>::new(factory, PROFILE, &format!("{}:{}", game.pid, game.hwnd), (400, 300));
        options.scope = "native".into();
        let runner = GuardedManualRoutines::new(options).unwrap();
        let stop = Arc::new(Event::new());
        stop.set();
        assert!(!runner.bring_game_forward(&stop));
    }

    /// The game_clicked_forward events of one bring_game_forward of `wait` s on `game`.
    fn clicks(game: &OwnedWindow, wait: f64) -> (bool, Vec<Value>) {
        let logs = scratch();
        let log = bsgo::event_log::start(logs.0.join("events.jsonl"));
        let (factory, made) = factory(None);
        let mut options = RoutinesOptions::<Blank>::new(factory, PROFILE, &format!("{}:{}", game.pid, game.hwnd), (400, 300));
        options.scope = "native".into();
        let forward = GuardedManualRoutines::new(options).unwrap().bring_game_forward_within(&Event::new(), wait);
        bsgo::event_log::stop();
        assert!(lock(&made).is_empty(), "no guarded input object: only the desktop click");
        let rows = bsgo::event_log::read(&log).into_iter().filter(|row| row["kind"] == "game_clicked_forward")
            .map(|row| row["detail"].clone()).collect();
        (forward, rows)
    }

    #[test]
    #[ignore = "desktop suite: taps Alt and clicks on the real desktop, which reaches whatever app has focus (the game, if it runs); run with --ignored only while BSGO is closed and nobody uses the PC"]
    fn a_game_that_stays_behind_is_clicked_on_itself_never_on_a_popup() {
        // The owned window never activates (WS_EX_NOACTIVATE): neither the Alt +
        // SetForegroundWindow step nor a click brings it in front, so each try ends in a click.
        let _screen = screen();
        let game = OwnedWindow::open("bsgo-forward-behind", (60, 60), (500, 360));
        let (forward, rows) = clicks(&game, 2.5);
        assert!(!forward);
        assert_eq!(rows, [json!({"spot": [0.5, 0.22], "in_front": false})]);
        let first = spot(&game, 0);
        let _popup = OwnedWindow::open("bsgo-forward-cover", (first.0 - 30, first.1 - 30), (60, 60));
        let (forward, rows) = clicks(&game, 2.5);
        assert!(!forward);
        assert_eq!(rows, [json!({"spot": [0.38, 0.28], "in_front": false})], "the popup's spot is skipped");
    }
}
