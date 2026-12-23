//! test_easy_launcher.py: easy launch admission, ownership and cleanup with fake native
//! bindings; `main` is driven through `run` with a fake side panel, browser and game.

use bsgo::easy_launcher::{Args, Candidate, EasyLauncher, GAME_TITLE, Launch, LauncherOptions, PROTOCOL, SERVICE_KIND,
                          compatible_listener, run};
use bsgo::exception::Exception;
use bsgo::hotkeys::HotkeyEvents;
use bsgo::manual_assist::{FocusHandover, ManualAssistController, Options, RunArgs, Runner, SnapshotProvider};
use bsgo::manual_assist_session::{Binding, SessionArgs, SessionSample};
use bsgo::native_capture::WindowGeometry;
use bsgo::side_panel::{Follower, Hotkeys, PanelProcess, SidePanel};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "support/snapshots.rs"]
mod snapshots;
use snapshots::{Shot, snapshot};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-launcher-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(bsgo::observer_ui::resolve(&path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn game(size: (i32, i32)) -> WindowGeometry {
    WindowGeometry::new(17, 42, GAME_TITLE, size, (20, 30))
}

fn binding(geometry: WindowGeometry) -> Binding {
    Binding {
        geometry,
        source: Arc::new(|_, _| Err(Exception::runtime("no capture in tests"))),
        recognizer: Arc::new(|_| Ok(Box::new(|_: &SessionSample| Err("no reader in tests".to_string())))),
        dispatcher: Arc::new(|_, _| Err(Exception::runtime("no input in tests"))),
        ready: Arc::new(|| None),
        handover: None,
    }
}

type SessionFn = dyn Fn(&Path, SessionArgs) -> Result<Value, Exception> + Send + Sync;

fn options(discover: impl Fn() -> Vec<WindowGeometry> + Send + Sync + 'static,
           bind: impl Fn(isize) -> Result<Binding, Exception> + Send + Sync + 'static,
           session: Arc<SessionFn>) -> LauncherOptions {
    LauncherOptions {
        discover: Arc::new(move || Ok(discover().into_iter().map(Candidate::Window).collect())),
        binding: Arc::new(move |hwnd, _, _, _| bind(hwnd)),
        session_runner: session,
        synthetic: false,
        fit_window: Arc::new(|_, _| panic!("no resize in this test")),
        // Never the real window move: the fake handles could name a real window.
        place_window: Arc::new(|_| false),
    }
}

fn no_session() -> Arc<SessionFn> {
    Arc::new(|_, _| panic!("no session in this test"))
}

fn launcher(directory: &Path, options: LauncherOptions) -> Arc<EasyLauncher> {
    EasyLauncher::new(directory, &directory.join("runs"), options).unwrap()
}

fn report(error: Value) -> Value {
    json!({"shutdown": {"recognition": true, "source": true, "manual_actions": true, "observer_server": true}, "error": error})
}

fn provider(make: impl Fn() -> Snapshot + Send + Sync + 'static) -> SnapshotProvider {
    Arc::new(move || Ok(Some(Arc::new(make()))))
}

fn controller(output: &Path, options: Options) -> Arc<ManualAssistController> {
    ManualAssistController::new(output, options).unwrap()
}

fn ready(args: &SessionArgs, controller: &Arc<ManualAssistController>) {
    (args.on_ready.as_ref().unwrap())(controller.clone(), None, None);
}

fn wait_until(mut condition: impl FnMut() -> bool, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !condition() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_done(launcher: &EasyLauncher) -> Value {
    wait_until(|| !launcher.session_thread_alive(), 2);
    assert!(!launcher.session_thread_alive(), "launcher worker did not finish");
    launcher.startup_snapshot()
}

fn water() -> Value {
    json!({"resources": ["Water"]})
}

struct Refusing;

impl Runner for Refusing {
    fn run(&self, _: &str, _: RunArgs) -> Result<Value, Exception> {
        panic!("must not run an action")
    }
}

fn calibrated(at: Option<f64>) -> Snapshot {
    let mut observed = Shot { at, ..Shot::default() }.snapshot();
    let acquired = observed.acquired_at;
    observed.fields.insert("ocr_evidence".into(), FieldValue::new(
        json!({"startup_calibration": {"status": "registered", "input_authorized": false}}), acquired).unwrap());
    observed
}

#[test]
fn missing_ambiguous_and_unsupported_game_are_visible_retryable_without_binding() {
    let cases: Vec<(Vec<WindowGeometry>, &str)> = vec![
        (vec![], "No visible game"),
        (vec![game((2560, 1440)), game((2560, 1440))], "Multiple game"),
        (vec![WindowGeometry::new(17, 42, "Another game", (1920, 1080), (0, 0))], "Unexpected game window title"),
        (vec![game((2560, 1440)), WindowGeometry::new(18, 43, GAME_TITLE, (1920, 1080), (0, 0))], "Multiple game"),
    ];
    for (candidates, message) in cases {
        let scratch = Scratch::new();
        let launcher = launcher(&scratch.0, options(move || candidates.clone(), |_| panic!("must not bind"), no_session()));
        assert_eq!(launcher.retry_connection()["accepted"], true);
        let state = wait_done(&launcher);
        assert!(state["reason"].as_str().unwrap().contains(message), "{message}: {}", state["reason"]);
        assert_eq!(launcher.start_action("auto_mine", Some(&water())).unwrap()["reason"], "game_connection_not_attached");
        assert_eq!(state["retry_available"], true);
        assert!(launcher.close(45.));
    }
}

#[test]
fn detected_dimensions_configure_observation_and_block_uncalibrated_actions() {
    // Other sizes: routines without scaled readers are refused; those with them
    // (Auto-fight, selected-asteroid scans) stay available.
    for size in [(1920, 1080), (3840, 2160), (1920, 1200)] {
        let scratch = Scratch::new();
        let configs: Arc<Mutex<Vec<Value>>> = Arc::default();
        let session: Arc<SessionFn> = {
            let configs = configs.clone();
            Arc::new(move |output, args| {
                configs.lock().unwrap().push(args.configuration.clone());
                let mut options = Options::new(provider(|| calibrated(None)));
                options.runner = Some(Arc::new(Refusing));
                let controller = controller(output, options);
                ready(&args, &controller);
                controller.close(40., None);
                Ok(report(Value::Null))
            })
        };
        let launcher = launcher(&scratch.0, options(move || vec![game(size)], move |_| Ok(binding(game(size))), session));
        launcher.retry_connection();
        let state = wait_done(&launcher);
        assert_eq!(state["game"]["client_size"], json!([size.0, size.1]));
        assert_eq!(configs.lock().unwrap()[0]["wheel_point"], json!([size.0 / 2, size.1 / 3]));
        assert_eq!(state["game"]["startup_layout"]["control_supported"], false);
        assert_eq!(state["game"]["startup_layout"]["calibration"]["status"], "pending");
        assert_eq!(launcher.actions_snapshot()["current_observation"]["layout_calibration"]["status"], "registered");
        assert_eq!(state["game"]["startup_layout"]["scaled_routines"],
                   json!(["npc_fight", "scan_selected", "auto_scan_selected", "scan_nearby_unscanned", "scan_field", "auto_mine",
                          "spectris_farm", "ship_change", "travel", "fly_to", "ui_probe", "gear_change"]));
        let refused = launcher.start_action("approach_current_target", None).unwrap();
        assert_eq!((&refused["accepted"], &refused["reason"]), (&json!(false), &json!("game_client_dimensions_not_control_validated")));
        let actions = launcher.actions_snapshot();
        assert_eq!(actions["assessment_context"], Value::Null);
        assert_eq!(actions["routines"]["approach_current_target"]["reason"], "game_client_dimensions_not_control_validated");
        assert_ne!(actions["routines"]["npc_fight"]["reason"], "game_client_dimensions_not_control_validated");
        assert!(launcher.close(45.));
    }
}

#[test]
fn calibration_status_requires_attached_fresh_observation() {
    let scratch = Scratch::new();
    let clock = Arc::new(AtomicU64::new(20f64.to_bits()));
    let (attached, finish) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let session: Arc<SessionFn> = {
        let (clock, attached, finish) = (clock.clone(), attached.clone(), finish.clone());
        Arc::new(move |output, args| {
            let observed = calibrated(Some(20.));
            let mut options = Options::new(provider(move || observed.clone()));
            let clock = clock.clone();
            options.clock = Arc::new(move || f64::from_bits(clock.load(Ordering::SeqCst)));
            let controller = controller(output, options);
            ready(&args, &controller);
            attached.set();
            finish.wait(Some(5.));
            controller.close(40., None);
            Ok(report(Value::Null))
        })
    };
    let launcher = launcher(&scratch.0, options(|| vec![game((1920, 1200))], |_| Ok(binding(game((1920, 1200)))), session));
    launcher.retry_connection();
    assert!(attached.wait(Some(2.)));
    let status = || launcher.startup_snapshot()["game"]["startup_layout"]["calibration"]["status"].clone();
    assert_eq!(status(), "registered");
    clock.store(23f64.to_bits(), Ordering::SeqCst);
    assert_eq!(status(), "pending");
    clock.store(20f64.to_bits(), Ordering::SeqCst);
    assert_eq!(status(), "registered");
    finish.set();
    assert_eq!(wait_done(&launcher)["phase"], "disconnected");
    assert_eq!(status(), "pending");
    assert!(launcher.close(45.));
}

fn attaching_session(configurations: Arc<Mutex<Vec<Value>>>, error: Value) -> Arc<SessionFn> {
    Arc::new(move |output, args| {
        configurations.lock().unwrap().push(args.configuration.clone());
        let controller = controller(output, Options::new(provider(snapshot)));
        ready(&args, &controller);
        controller.close(40., None);
        Ok(report(error.clone()))
    })
}

#[test]
fn retry_discovers_a_new_size_instead_of_reusing_previous_layout() {
    let scratch = Scratch::new();
    let window = Arc::new(Mutex::new(game((2560, 1440))));
    let configurations: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (seen, bound) = (window.clone(), window.clone());
    let launcher = launcher(&scratch.0, options(move || vec![seen.lock().unwrap().clone()],
        move |_| Ok(binding(bound.lock().unwrap().clone())), attaching_session(configurations.clone(), json!("window_resized"))));
    launcher.retry_connection();
    let first = wait_done(&launcher);
    *window.lock().unwrap() = game((3840, 2160));
    launcher.retry_connection();
    let second = wait_done(&launcher);
    assert_eq!(configurations.lock().unwrap()[1]["client_size"], json!([3840, 2160]));
    assert_eq!(second["game"]["startup_layout"]["mode"], "auto_calibration");
    assert_ne!(first["game"]["connection_id"], second["game"]["connection_id"]);
    assert!(launcher.close(45.));
}

#[test]
fn a_reopened_game_is_attached_without_retry_or_restart() {
    // Live 2026-11-30: the game closed at 01:44 and was reopened; the dashboard kept the dead
    // session and refused a travel start until it was restarted.
    let scratch = Scratch::new();
    let windows = Arc::new(Mutex::new(vec![game((2560, 1440))]));
    let sessions: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (seen, bound) = (windows.clone(), windows.clone());
    let launcher = launcher(&scratch.0, options(move || seen.lock().unwrap().clone(),
        move |_| Ok(binding(bound.lock().unwrap()[0].clone())),
        attaching_session(sessions.clone(), json!("source_failure: NativeCaptureError: Target window is no longer alive"))));
    launcher.retry_connection();
    assert_eq!(wait_done(&launcher)["phase"], "blocked");
    assert!(!launcher.reattach().unwrap(), "the same dead window: no retry loop");
    windows.lock().unwrap().clear();
    assert!(!launcher.reattach().unwrap(), "no game open: nothing to attach");
    windows.lock().unwrap().push(WindowGeometry::new(99, 77, GAME_TITLE, (2560, 1440), (20, 30)));
    assert!(launcher.reattach().unwrap(), "the reopened game");
    wait_done(&launcher);
    let hwnds: Vec<Value> = sessions.lock().unwrap().iter().map(|c| c["hwnd"].clone()).collect();
    assert_eq!(hwnds, [json!(17), json!(99)]);
    assert!(!launcher.reattach().unwrap(), "attached once per window");
    assert!(launcher.close(45.));
    assert!(!launcher.reattach().unwrap(), "a closed launcher attaches nothing");
}

struct Drained;

impl Runner for Drained {
    fn run(&self, _: &str, _: RunArgs) -> Result<Value, Exception> {
        Ok(json!({"state": "blocked", "reason": "fixture_finished", "final_stop_observed": true,
                  "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true}}))
    }
}

#[test]
fn attach_is_unassessed_and_does_not_activate_game() {
    let scratch = Scratch::new();
    let (attached, finish) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let callbacks: Arc<Mutex<Vec<String>>> = Arc::default();
    let handover: FocusHandover = {
        let callbacks = callbacks.clone();
        Arc::new(move |cause: &str| {
            callbacks.lock().unwrap().push(cause.into());
            Ok(json!({"accepted": true}))
        })
    };
    let session: Arc<SessionFn> = {
        let (attached, finish) = (attached.clone(), finish.clone());
        Arc::new(move |output, args| {
            let mut options = Options::new(provider(snapshot));
            options.runner = Some(Arc::new(Drained));
            options.focus_handover_capability = args.focus_handover_capability.clone();
            options.wheel_point = args.wheel_point.clone();
            options.wheel_point_description = args.wheel_point_description.clone();
            let controller = controller(&output.join("actions"), options);
            ready(&args, &controller);
            attached.set();
            finish.wait(Some(2.));
            controller.close(40., None);
            Ok(report(Value::Null))
        })
    };
    let launcher = launcher(&scratch.0, options(|| vec![game((2560, 1440))],
        move |_| Ok(Binding { handover: Some(handover.clone()), ..binding(game((2560, 1440))) }), session));
    launcher.retry_connection();
    assert!(attached.wait(Some(1.)));
    let state = launcher.startup_snapshot();
    assert_eq!(state["phase"], "connected");
    assert_eq!(state["game"]["window_attached"], true);
    assert_eq!(state["game"]["observation_healthy"], true);
    assert_eq!(state["focus_handover"]["enabled"], false);
    assert!(callbacks.lock().unwrap().is_empty());
    let context = launcher.actions_snapshot()["assessment_context"].clone();
    assert_eq!(context["flight_point_assessed"], false);
    assert!(context["flight_point_description"].as_str().unwrap().contains("upper-center"));
    assert_eq!(launcher.set_focus_handover(&json!(true))["accepted"], true);
    assert!(callbacks.lock().unwrap().is_empty());
    assert_eq!(launcher.retry_connection()["accepted"], false);
    finish.set();
    wait_done(&launcher);
    assert_eq!(launcher.start_action("auto_mine", Some(&water())).unwrap()["reason"], "controller_closed");
    assert!(launcher.close(45.));
}

#[test]
fn fit_game_window_resizes_unsupported_client_then_reconnects() {
    let scratch = Scratch::new();
    let windows = Arc::new(Mutex::new(vec![game((3192, 1806))]));
    let fitted: Arc<Mutex<Vec<(isize, (u32, u32))>>> = Arc::default();
    let sessions: Arc<Mutex<Vec<Value>>> = Arc::default();
    let session: Arc<SessionFn> = {
        let sessions = sessions.clone();
        Arc::new(move |output, args| {
            sessions.lock().unwrap().push(args.configuration["client_size"].clone());
            let controller = controller(output, Options::new(provider(snapshot)));
            ready(&args, &controller);
            let cancel = args.cancel_file.clone().unwrap();
            wait_until(|| cancel.exists(), 2);
            controller.close(40., None);
            Ok(report(Value::Null))
        })
    };
    let (seen, bound) = (windows.clone(), windows.clone());
    let mut options = options(move || seen.lock().unwrap().clone(), move |_| Ok(binding(bound.lock().unwrap()[0].clone())), session);
    options.fit_window = {
        let (fitted, windows) = (fitted.clone(), windows.clone());
        Arc::new(move |hwnd, size| {
            fitted.lock().unwrap().push((hwnd, size));
            windows.lock().unwrap()[0] = game((size.0 as i32, size.1 as i32));
            Ok(size)
        })
    };
    let launcher = launcher(&scratch.0, options);
    launcher.retry_connection();
    wait_until(|| launcher.startup_snapshot()["phase"] == "connected", 2);
    assert_eq!(launcher.startup_snapshot()["game"]["startup_layout"]["control_supported"], false);
    let outcome = launcher.fit_game_window();
    assert_eq!(outcome["accepted"], true, "{outcome}");
    assert_eq!(*fitted.lock().unwrap(), [(17, (2560, 1440))]);
    wait_until(|| sessions.lock().unwrap().len() >= 2 && launcher.startup_snapshot()["phase"] == "connected", 3);
    let state = launcher.startup_snapshot();
    assert_eq!(*sessions.lock().unwrap(), [json!([3192, 1806]), json!([2560, 1440])]);
    assert_eq!(state["game"]["startup_layout"]["control_supported"], true);
    assert_eq!(launcher.fit_game_window()["reason"], "game_window_already_validated_size");
    assert_eq!(fitted.lock().unwrap().len(), 1);
    std::fs::write(state["game"]["cancel_file"].as_str().unwrap(), "done").unwrap();
    wait_done(&launcher);
    assert!(launcher.close(45.));
}

#[test]
fn a_client_area_off_the_screen_is_moved_on_before_connecting() {
    // Live 2026-12-05: the game windowed at 2560x1440 opened with its client at (0,12).
    let scratch = Scratch::new();
    let off = WindowGeometry::new(17, 42, GAME_TITLE, (2560, 1440), (0, 12));
    let placed = WindowGeometry::new(17, 42, GAME_TITLE, (2560, 1440), (0, 0));
    let looks = Arc::new(Mutex::new(vec![vec![off], vec![placed]]));
    let (moved, bound): (Arc<Mutex<Vec<isize>>>, Arc<Mutex<Vec<isize>>>) = (Arc::default(), Arc::default());
    let bound_in = bound.clone();
    let mut options = options(move || looks.lock().unwrap().remove(0), move |hwnd| {
        bound_in.lock().unwrap().push(hwnd);
        Err(Exception::value("binding refused in test"))
    }, no_session());
    let moved_in = moved.clone();
    options.place_window = Arc::new(move |hwnd| {
        moved_in.lock().unwrap().push(hwnd);
        true
    });
    let launcher = launcher(&scratch.0, options);
    launcher.retry_connection();
    let state = wait_done(&launcher);
    assert_eq!(*moved.lock().unwrap(), [17]);
    assert_eq!(*bound.lock().unwrap(), [17]);
    assert_eq!(state["candidates"][0]["screen_origin"], json!([0, 0]));
    assert_eq!(state["reason"], "binding refused in test");
}

#[test]
fn a_game_window_already_on_the_screen_is_never_moved() {
    let scratch = Scratch::new();
    let looked = Arc::new(AtomicUsize::new(0));
    let counted = looked.clone();
    let launcher = launcher(&scratch.0, options(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        vec![game((2560, 1440))]
    }, |_| Err(Exception::value("binding refused in test")), no_session()));
    launcher.retry_connection();
    wait_done(&launcher);
    assert_eq!(looked.load(Ordering::SeqCst), 1);
}

#[test]
fn fit_game_window_refusals_keep_session_and_never_resize() {
    let scratch = Scratch::new();
    let small = game((1920, 1080));
    let refusing = || -> bsgo::easy_launcher::FitWindow {
        Arc::new(|_, _| Err(Exception::value("game_monitor_too_small_for_validated_size")))
    };
    let unbound = |_| -> Result<Binding, Exception> { panic!("must not bind") };
    for (candidates, reason) in [(vec![], "game_window_not_found"), (vec![small.clone(), small.clone()], "game_window_not_unique")] {
        let mut options = options(move || candidates.clone(), unbound, no_session());
        options.fit_window = Arc::new(|_, _| panic!("must not resize"));
        assert_eq!(launcher(&scratch.0, options).fit_game_window()["reason"], reason);
    }
    let mut refused = options({ let small = small.clone(); move || vec![small.clone()] }, unbound, no_session());
    refused.fit_window = refusing();
    let outcome = launcher(&scratch.0, refused).fit_game_window();
    assert_eq!(outcome["accepted"], false);
    assert_eq!(outcome["reason"], "game_monitor_too_small_for_validated_size");
    let mut unapplied = options(move || vec![small.clone()], unbound, no_session());
    unapplied.fit_window = Arc::new(|_, _| Ok((1920, 1080)));
    assert_eq!(launcher(&scratch.0, unapplied).fit_game_window()["reason"], "game_window_size_not_applied");
}

fn counted_session(calls: Arc<AtomicUsize>, outcome: Result<Value, Exception>) -> Arc<SessionFn> {
    Arc::new(move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        outcome.clone()
    })
}

#[test]
fn failed_worker_shutdown_blocks_retry_even_without_input_owner() {
    let scratch = Scratch::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let launcher = launcher(&scratch.0, options(|| vec![game((2560, 1440))], |_| Ok(binding(game((2560, 1440)))),
        counted_session(calls.clone(), Ok(json!({"shutdown": {"recognition": false, "source": false, "manual_actions": true},
                                                 "error": null})))));
    launcher.retry_connection();
    let state = wait_done(&launcher);
    assert_eq!(state["cleanup_unresolved"], true);
    assert_eq!(state["retry_available"], false);
    assert_eq!(launcher.retry_connection()["reason"], "previous_session_shutdown_unresolved");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!launcher.close(45.));
}

#[test]
fn unknown_cleanup_on_session_exception_or_missing_flags_blocks_retry() {
    for outcome in [Err(Exception::runtime("fixture_failure_after_source_start")),
                    Ok(json!({"shutdown": {"manual_actions": true}, "error": null}))] {
        let scratch = Scratch::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let launcher = launcher(&scratch.0, options(|| vec![game((2560, 1440))], |_| Ok(binding(game((2560, 1440)))),
                                                    counted_session(calls.clone(), outcome)));
        launcher.retry_connection();
        assert_eq!(wait_done(&launcher)["cleanup_unresolved"], true);
        assert_eq!(launcher.retry_connection()["accepted"], false);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!launcher.close(45.));
    }
}

#[test]
fn retry_revalidates_changed_window_and_never_reuses_controller_assessments() {
    let scratch = Scratch::new();
    let configurations: Arc<Mutex<Vec<Value>>> = Arc::default();
    let launcher = launcher(&scratch.0, options(|| vec![game((2560, 1440))], |_| Ok(binding(game((2560, 1440)))),
                                                attaching_session(configurations.clone(), json!("capture_failure"))));
    launcher.retry_connection();
    let first = wait_done(&launcher);
    launcher.retry_connection();
    let second = wait_done(&launcher);
    assert_ne!(first["game"]["connection_id"], second["game"]["connection_id"]);
    assert_ne!(first["game"]["cancel_file"], second["game"]["cancel_file"]);
    assert_eq!(configurations.lock().unwrap().len(), 2);
    assert!(launcher.close(45.));
}

#[test]
fn listener_reuse_requires_owned_nonce_workspace_and_attached_kind() {
    let scratch = Scratch::new();
    let directory = &scratch.0;
    let metadata = directory.join("listener.json");
    let identity = "a".repeat(32);
    std::fs::write(&metadata, json!({"url": "http://127.0.0.1:9000/", "instance_id": identity}).to_string()).unwrap();
    let state = json!({"protocol": PROTOCOL, "service_kind": SERVICE_KIND, "instance_id": identity,
                       "workspace": directory.display().to_string(), "runs_root": directory.join("runs").display().to_string()});
    let runs = directory.join("runs");
    let answer = |body: Value| move |_: &str| Some(body.clone());
    assert_eq!(compatible_listener(&metadata, directory, &runs, Some(&answer(state.clone()))).as_deref(), Some("http://127.0.0.1:9000/"));
    let mut altered = Vec::new();
    for (key, value) in [("instance_id", json!("b".repeat(32))), ("service_kind", json!("unattached")),
                         ("workspace", json!(directory.join("other").display().to_string()))] {
        let mut changed = state.clone();
        changed[key] = value;
        altered.push(changed);
    }
    for changed in altered {
        assert_eq!(compatible_listener(&metadata, directory, &runs, Some(&answer(changed))), None);
    }
}

#[test]
fn nonobject_metadata_and_listener_response_are_ignored() {
    let scratch = Scratch::new();
    let directory = &scratch.0;
    let metadata = directory.join("listener.json");
    std::fs::write(&metadata, "[]").unwrap();
    let refuse = |_: &str| -> Option<Value> { panic!("malformed metadata must not fetch") };
    assert_eq!(compatible_listener(&metadata, directory, &directory.join("runs"), Some(&refuse)), None);
    std::fs::write(&metadata, json!({"url": "http://127.0.0.1:9000/", "instance_id": "a".repeat(32)}).to_string()).unwrap();
    assert_eq!(compatible_listener(&metadata, directory, &directory.join("runs"), Some(&|_: &str| Some(json!([])))), None);
}

// ---------------------------------------------------------------- main

struct FakeProcess;

impl PanelProcess for FakeProcess {
    fn pid(&self) -> u32 {
        4321
    }
    fn poll(&mut self) -> Option<i32> {
        Some(0)
    }
}

#[derive(Default)]
struct Desk {
    follower: Mutex<Vec<&'static str>>,
    hotkeys: AtomicUsize,
    opened: Mutex<Vec<String>>,
    browsed: Mutex<Vec<String>>,
    printed: Mutex<Vec<String>>,
}

struct DeskFollower(Arc<Desk>);

impl Follower for DeskFollower {
    fn last(&self) -> Value {
        json!({"panel": false})
    }
    fn start(&self) {
        self.0.follower.lock().unwrap().push("start");
    }
    fn stop(&self, _: f64) {
        self.0.follower.lock().unwrap().push("stop");
    }
}

struct DeskHotkeys;

impl Hotkeys for DeskHotkeys {
    fn start(&self) -> Value {
        json!({"F8": true})
    }
    fn stop(&self, _: f64) -> bool {
        true
    }
}

fn launch(desk: &Arc<Desk>, panel_opens: bool, launcher: LauncherOptions, stop: Arc<Event>) -> Launch {
    let (opened, browsed, printed, hotkeys) = (desk.clone(), desk.clone(), desk.clone(), desk.clone());
    let panel = SidePanel::new(Some(Arc::new(HotkeyEvents::default())), Some(Arc::new(DeskFollower(desk.clone()))),
        Box::new(move |_, _| {
            hotkeys.hotkeys.fetch_add(1, Ordering::SeqCst);
            Box::new(DeskHotkeys) as Box<dyn Hotkeys>
        }),
        Box::new(move |url| {
            opened.opened.lock().unwrap().push(url.into());
            panel_opens.then(|| Box::new(FakeProcess) as Box<dyn PanelProcess>)
        }),
        Box::new(|_| panic!("the fake panel exited by itself")));
    Launch {
        panel: Arc::new(panel),
        open_panel: Box::new(|_| panic!("no repeat launch here")),
        browser: Box::new(move |url| browsed.browsed.lock().unwrap().push(url.into())),
        launcher, stop,
        print: Box::new(move |text| printed.printed.lock().unwrap().push(text.into())),
    }
}

fn get(url: &str) -> Value {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, path) = rest.split_once('/').unwrap();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    write!(stream, "GET /{path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn bind_failure_before_serve_never_deadlocks_shutdown_or_starts_capture() {
    let scratch = Scratch::new();
    let local = scratch.0.join("logs/mining/dashboard-launcher");
    // listener.json is a folder: publishing the dashboard's address fails after the bind.
    std::fs::create_dir_all(local.join("listener.json")).unwrap();
    let desk = Arc::new(Desk::default());
    let looked = Arc::new(AtomicUsize::new(0));
    let counted = looked.clone();
    let options = options(move || { counted.fetch_add(1, Ordering::SeqCst); vec![] }, |_| panic!("must not bind"), no_session());
    let args = Args { workspace: scratch.0.clone(), runs_root: None, port: 0, no_browser: false, dashboard: false };
    let failure = run(&args, launch(&desk, true, options, Arc::new(Event::new()))).unwrap_err();
    assert_eq!(failure.kind, "OSError");
    assert_eq!(looked.load(Ordering::SeqCst), 0, "no game discovery");
    assert!(desk.browsed.lock().unwrap().is_empty());
    assert!(desk.opened.lock().unwrap().is_empty(), "the panel never opened");
    assert_eq!(*desk.follower.lock().unwrap(), ["stop"], "the panel closed once");
    let mut lease = bsgo::easy_launcher::WorkspaceLease::new(&local.join("workspace.lock"));
    assert!(lease.acquire().unwrap(), "the workspace lease was released");
    lease.close();
}

#[test]
fn unknown_occupied_port_gets_new_server_without_killing_listener() {
    // The side panel opens instead of the dashboard; the dashboard is the fallback.
    for (opens, browser_calls) in [(true, 0), (false, 1)] {
        let scratch = Scratch::new();
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let desk = Arc::new(Desk::default());
        let stop = Arc::new(Event::new());
        let options = options(Vec::new, |_| panic!("must not bind"), no_session());
        let args = Args { workspace: scratch.0.clone(), runs_root: None, port, no_browser: false, dashboard: false };
        let running = {
            let (desk, stop) = (desk.clone(), stop.clone());
            std::thread::spawn(move || run(&args, launch(&desk, opens, options, stop)))
        };
        let metadata = scratch.0.join("logs/mining/dashboard-launcher/listener.json");
        wait_until(|| metadata.exists(), 5);
        let row: Value = serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
        let url = row["url"].as_str().unwrap().to_string();
        assert_ne!(url, format!("http://127.0.0.1:{port}/"), "the occupied port is left to its listener");
        wait_until(|| get(&format!("{url}api/startup"))["phase"] == "blocked", 3);
        let startup = get(&format!("{url}api/startup"));
        assert_eq!(startup["protocol"], PROTOCOL);
        assert!(startup["reason"].as_str().unwrap().starts_with("No visible game window"), "{startup}");
        assert_eq!(startup["workspace"], scratch.0.display().to_string());
        assert_eq!(startup["runs_root"], scratch.0.join("logs").join("mining").join("live-20261003").display().to_string(), "one separator, as pathlib writes it");
        assert!(get(&format!("{url}api/dock"))["hotkeys"]["registered"].get("F8").is_some(), "the panel answers on the new port");
        // Live 2026-12-20: background builds starved the game reading until scans were refused.
        use windows::Win32::System::Threading::{ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetPriorityClass};
        // SAFETY: reads this process's own priority class.
        assert_eq!(unsafe { GetPriorityClass(GetCurrentProcess()) }, ABOVE_NORMAL_PRIORITY_CLASS.0, "it runs ahead of builds");
        stop.set();
        assert_eq!(running.join().unwrap().unwrap(), 0);
        assert_eq!(desk.hotkeys.load(Ordering::SeqCst), 1);
        assert_eq!(*desk.opened.lock().unwrap(), [url.trim_end_matches('/').to_string()]);
        assert_eq!(desk.browsed.lock().unwrap().len(), browser_calls);
        assert_eq!(*desk.follower.lock().unwrap(), ["start", "start", "stop"], "snapped, opened, closed");
        assert!(desk.printed.lock().unwrap().iter().any(|line| line == &format!("Mining dashboard: {url}")));
        assert!(desk.printed.lock().unwrap().iter().any(|line| line == "Hotkeys: F8 ready"));
        drop(occupied);
    }
}

#[test]
fn a_repeat_launch_reuses_the_running_dashboard_and_reopens_the_panel() {
    let scratch = Scratch::new();
    let desk = Arc::new(Desk::default());
    let stop = Arc::new(Event::new());
    let args = Args { workspace: scratch.0.clone(), runs_root: None, port: 0, no_browser: false, dashboard: false };
    let running = {
        let (desk, stop, args) = (desk.clone(), stop.clone(), args.clone());
        std::thread::spawn(move || run(&args, launch(&desk, true, options(Vec::new, |_| panic!("must not bind"), no_session()), stop)))
    };
    let metadata = scratch.0.join("logs/mining/dashboard-launcher/listener.json");
    wait_until(|| metadata.exists(), 5);
    let url = serde_json::from_slice::<Value>(&std::fs::read(&metadata).unwrap()).unwrap()["url"].as_str().unwrap().to_string();
    let reopened: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut repeat = launch(&Arc::new(Desk::default()), true,
                            options(|| panic!("a repeat launch never looks for the game"), |_| panic!("must not bind"), no_session()),
                            Arc::new(Event::new()));
    let seen = reopened.clone();
    repeat.open_panel = Box::new(move |url| {
        seen.lock().unwrap().push(url.into());
        true
    });
    assert_eq!(run(&args, repeat).unwrap(), 0);
    assert_eq!(*reopened.lock().unwrap(), [url.trim_end_matches('/').to_string()]);
    stop.set();
    assert_eq!(running.join().unwrap().unwrap(), 0);
}
