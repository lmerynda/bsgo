//! test_e2e_wingman.py: the Wingman CLI client against the real dashboard server (make_server on a
//! free port) and a controller whose routine body is a fake game; `stop-everything` runs the
//! built `bsgo-dashboard wingman` command. The last case starts a fresh dashboard as Mining
//! Dashboard does: the launcher finds a (fake) game, runs the real session and starts Auto-mine.

use bsgo::easy_launcher::{Candidate, EasyLauncher, GAME_TITLE, LauncherOptions};
use bsgo::escalate::Escalation;
use bsgo::event_log;
use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::live_frame::{SampleSource, SourceError};
use bsgo::manual_assist::{ManualAssistController, Options, RunArgs, Runner};
use bsgo::manual_assist_session::{Binding, SessionArgs, SessionSample, run_manual_assist_session};
use bsgo::manual_routines::{GuardedManualRoutines, RoutinesOptions};
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::observer_ui::{ActionAdapter, Adapters, DashboardServer, StartupAdapter, TailnetAccess, make_server};
use bsgo::diagnostics::FrameSource;
use bsgo::recognition::{RecognitionResult, Sample, Source};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use bsgo::wingman::{Start, Wingman, log};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[path = "support/scripted_keys.rs"]
mod scripted_keys;
use scripted_keys::KeyDispatcher;

const PROFILE: &str = "largehud-20261003";
const ORIGIN: &str = "https://workstation.example.ts.net:8447";
const LOGIN: &str = "owner@example.com";
const DROPPED: &str = "RuntimeError: SendInput inserted 1/3 events (error 0)";

/// The event log is process-wide: one test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-e2e-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scene() -> Option<Arc<Snapshot>> {
    let at = bsgo::clock::monotonic();
    let values = [("asteroid_selected", json!(false)), ("speed", json!(0)), ("hull_current", json!(5005)), ("hull_max", json!(5005)),
                  ("view_revision", json!(1)), ("selection_track_id", json!(1))];
    let fields = values.into_iter().map(|(k, v)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
    let mut row = Snapshot::new(1, 1, 1, at, at, PROFILE, (4, 3), fields);
    row.window_id = "42:17".into();
    Some(Arc::new(row))
}

type Handler = Box<dyn Fn() -> Result<Value, Exception> + Send + Sync>;

/// Stands in for a routine's body: runs until told how to end, as a real run would.
struct Game {
    started: Event,
    finish: Event,
    ending: Mutex<Map<String, Value>>,
    cancels: Mutex<Vec<String>>,
    assessment: Mutex<Value>,
    /// Each bring_game_forward call.
    forward: AtomicUsize,
    in_front: Event,
    forwarding: Event,
    stop_movement: Mutex<Option<Handler>>,
    close_map: Mutex<Option<Handler>>,
}

impl Game {
    fn new() -> Arc<Self> {
        let game = Game { started: Event::new(), finish: Event::new(), ending: Mutex::default(), cancels: Mutex::default(),
            assessment: Mutex::new(Value::Null), forward: AtomicUsize::new(0), in_front: Event::new(), forwarding: Event::new(),
            stop_movement: Mutex::new(None), close_map: Mutex::new(None) };
        game.in_front.set();
        Arc::new(game)
    }

    fn end(&self, ending: Value) {
        self.started.clear();
        *self.ending.lock().unwrap() = ending.as_object().unwrap().clone();
        self.finish.set();
    }

    fn reset(&self) {
        self.started.clear();
        self.finish.clear();
    }
}

impl Runner for Game {
    fn run(&self, _name: &str, args: RunArgs) -> Result<Value, Exception> {
        *self.assessment.lock().unwrap() = args.assessment.clone();
        self.finish.clear();
        let backend = bsgo::input::RecordingInputBackend::new(bsgo::input::BackendOptions::default()).unwrap();
        let (down, _) = backend.press_key("Z", &bsgo::input::Context::default()).unwrap();
        (args.on_delivery)(&down, "injected");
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
        ["visible_scan", "spectris_farm", "npc_fight", "auto_mine"].contains(&name)
    }
    fn has(&self, method: &str) -> bool {
        match method {
            "bring_game_forward" => true,
            "stop_movement" => self.stop_movement.lock().unwrap().is_some(),
            "close_map" => self.close_map.lock().unwrap().is_some(),
            _ => false,
        }
    }
    fn stop_movement(&self) -> Result<Value, Exception> {
        (self.stop_movement.lock().unwrap().as_ref().unwrap())()
    }
    fn close_map(&self) -> Result<Value, Exception> {
        (self.close_map.lock().unwrap().as_ref().unwrap())()
    }
    fn bring_game_forward(&self, stop: &Arc<Event>) -> bool {
        self.forward.fetch_add(1, Ordering::SeqCst);
        self.forwarding.set();
        while !self.in_front.is_set() && !stop.is_set() {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.in_front.is_set() && !stop.is_set()
    }
}

/// The dashboard server on a free port, serving until dropped.
struct Served {
    port: u16,
    observer: Arc<bsgo::observer_ui::Observer>,
    shutdown: bsgo::http::Shutdown,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Served {
    fn new(server: DashboardServer) -> Self {
        let (port, observer, shutdown) = (server.server_port(), server.observer.clone(), server.shutdown_handle());
        Served { port, observer, shutdown, thread: Some(std::thread::spawn(move || server.serve_forever())) }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn client(port: u16) -> Wingman {
    let mut wingman = Wingman::new(Some(port));
    wingman.focuser = Some(Box::new(|| true)); // the one call into the real desktop
    wingman
}

struct Dashboard {
    _serial: MutexGuard<'static, ()>,
    scratch: Scratch,
    events: PathBuf,
    game: Arc<Game>,
    controller: Arc<ManualAssistController>,
    served: Served,
    wingman: Wingman,
}

impl Dashboard {
    fn new() -> Self {
        Dashboard::with(|_| {})
    }

    fn with(tweak: impl FnOnce(&mut Options)) -> Self {
        let serial = serial();
        let scratch = Scratch::new();
        let events = scratch.0.join("events");
        event_log::start(events.join("20261124-085935-test.jsonl"));
        let game = Game::new();
        let mut options = Options::new(Arc::new(|| Ok(scene())));
        options.runner = Some(game.clone());
        tweak(&mut options);
        let controller = ManualAssistController::new(scratch.0.join("session"), options).unwrap();
        let adapters = Adapters { action_adapter: Some(Arc::new(controller.clone()) as Arc<dyn ActionAdapter>),
                                  tailnet: Some(TailnetAccess::new(ORIGIN, LOGIN).unwrap()), ..Default::default() };
        let served = Served::new(make_server(&scratch.0.join("runs"), 0, adapters).unwrap());
        let wingman = client(served.port);
        Dashboard { _serial: serial, scratch, events, game, controller, served, wingman }
    }

    fn status(&self) -> Value {
        self.wingman.status().unwrap()
    }

    fn owner(&self) -> Value {
        self.status()["owner"].clone()
    }

    fn wait_for_idle(&self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if self.owner()["owner"].is_null() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("still owned: {}", self.owner());
    }

    fn start(&self, routine: &str, start: Start) -> Value {
        self.wingman.start(routine, &start).unwrap()
    }

    fn mine(&self, resource: &str) -> Value {
        self.start("auto_mine", Start { resources: Some(vec![resource.into()]), ..Start::default() })
    }

    fn start_farm(&self, routine: &str) -> Value {
        let reply = self.start(routine, Start::default());
        assert_eq!(reply["accepted"], true, "{reply}");
        assert!(self.game.started.wait(Some(2.)));
        reply
    }

    fn stop(&self, routine: &str) -> Value {
        self.wingman.stop_routine(routine).unwrap()
    }

    fn post(&self, body: Value) -> Value {
        self.wingman.post("/api/startup", &body).unwrap()
    }

    fn routine(&self, name: &str) -> Value {
        self.status()["routines"][name].clone()
    }

    /// `python -m bsgo_offline.wingman --port N ...`, as the built app runs it.
    fn cli(&self, args: &[&str]) -> Value {
        let port = self.served.port.to_string();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_bsgo-dashboard"))
            .args(["wingman", "--port", &port]).args(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)))
    }

    fn logged(&self) -> Vec<Map<String, Value>> {
        event_log::read(self.events.join("20261124-085935-test.jsonl"))
    }

    fn kinds_of(&self, source: &str) -> Vec<Map<String, Value>> {
        self.logged().into_iter().filter(|r| r["source"] == source).collect()
    }

    fn ended(&self) -> Vec<Map<String, Value>> {
        self.logged().into_iter().filter(|r| r["kind"] == "run_ended").collect()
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

    fn hand_over(&self) -> Arc<Mutex<Vec<Vec<String>>>> {
        let launched: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let seen = launched.clone();
        let hand = Arc::new(Escalation::new(self.events.join("hand-over.json"),
            Some(Box::new(move |command: &[String], _: &Path| {
                seen.lock().unwrap().push(command.to_vec());
                Ok("backgrounded".to_string())
            })), Some(Box::new(|| false)), None, None));
        self.controller.set_on_run_end(Some(Arc::new(move |end: Value| { hand.handle(&end); })));
        launched
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        self.game.end(json!({}));
        self.controller.close(5., None);
        event_log::stop();
        let _ = &self.scratch;
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_run_that_fails_by_itself_is_handed_to_claude_and_a_user_stop_is_not() {
    let d = Dashboard::new();
    let launched = d.hand_over();
    d.start_farm("gemino_farm");
    assert_eq!(d.stop("spectris_farm")["accepted"], true);
    d.wait_for_idle();
    d.game.reset();
    let reply = d.mine("Water");
    assert_eq!(reply["accepted"], true, "{reply}");
    assert!(d.game.started.wait(Some(2.)));
    d.game.end(json!({"reason": "no_rocks_in_view"}));
    d.wait_for_idle();
    wait_until(|| !launched.lock().unwrap().is_empty());
    let launched = launched.lock().unwrap().clone();
    assert_eq!(launched.len(), 1, "the user's stop of the farm started nothing");
    assert!(launched[0].contains(&"--bg".to_string()));
    assert!(launched[0].last().unwrap().contains("Routine: auto_mine."));
    assert!(d.kinds_of("escalation").iter().any(|r| r["kind"] == "skipped"));
}

#[test]
fn a_run_shows_as_running_until_it_ends_then_its_switch_is_off() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    assert_eq!(d.owner()["owner"], "spectris_farm");
    d.game.end(json!({}));
    d.wait_for_idle();
    assert!(d.routine("spectris_farm").get("active").is_none_or(|a| a != true));
}

#[test]
fn farm_presets_start_spectris_farm_with_their_targets_prey_and_hp_limit() {
    let d = Dashboard::new();
    for (preset, targets, prey, max_hp, platform_hp) in [("gemino_farm", json!(["Drones"]), "blue", 1000000, Value::Null),
                                                         ("bonamist_farm", json!(["Platforms", "Drones"]), "yellow", 2000, json!(4250)),
                                                         ("serpentos_farm", json!(["Drones"]), "both", 4000, Value::Null)] {
        d.game.reset();
        d.start_farm(preset);
        assert_eq!(d.owner()["owner"], "spectris_farm");
        let a = d.game.assessment.lock().unwrap().clone();
        assert_eq!((&a["targets"], &a["prey"], &a["max_hp"], a.get("platform_hp").cloned().unwrap_or(Value::Null)),
                   (&targets, &json!(prey), &json!(max_hp), platform_hp), "{preset}");
        let focused = ["gemino_farm", "serpentos_farm"].contains(&preset);
        assert_eq!(a.get("one_at_a_time"), focused.then_some(&json!(true)), "{preset}: every rocket stays on one target");
        d.game.end(json!({}));
        d.wait_for_idle();
    }
}

#[test]
fn the_switch_stops_a_run() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    assert_eq!(d.stop("spectris_farm")["accepted"], true);
    d.wait_for_idle();
    assert_eq!(*d.game.cancels.lock().unwrap(), ["explicit stop: cli"]);
}

#[test]
fn auto_mine_ending_without_a_seen_stop_is_off_and_another_mode_can_start() {
    // Live: Auto-mine ended on under_attack, the switch stayed on, and Gemino farm was locked out.
    let d = Dashboard::new();
    let reply = d.mine("Water");
    assert_eq!(reply["accepted"], true, "{reply}");
    assert!(d.game.started.wait(Some(2.)));
    d.game.end(json!({"reason": "under_attack", "final_stop_observed": false}));
    d.wait_for_idle();
    assert!(d.routine("auto_mine")["error"].as_str().unwrap().contains("navigation_stop_not_observed"));
    d.game.reset();
    d.start_farm("gemino_farm");
    assert_eq!(d.owner()["owner"], "spectris_farm");
}

#[test]
fn input_still_held_when_a_run_ends_blocks_everything_else() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    d.game.end(json!({"shutdown": {"input_idle": false, "dispatcher": true, "recognition": true, "source": true}}));
    wait_until(|| d.owner()["state"] == "faulted");
    assert_eq!(d.owner()["state"], "faulted");
    assert_eq!(d.routine("spectris_farm")["reason"], "cleanup_unresolved");
    assert_eq!(d.start("gemino_farm", Start::default())["reason"], "input_owner_busy");
}

#[test]
fn only_one_routine_runs_at_a_time() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    assert_eq!(d.start("npc_fight", Start::default())["accepted"], false);
    d.game.end(json!({}));
    d.wait_for_idle();
}

#[test]
fn stop_everything_stops_a_running_routine_and_the_next_start_is_accepted() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    assert_eq!(d.cli(&["stop-everything"])["accepted"], true);
    d.wait_for_idle();
    assert_eq!(*d.game.cancels.lock().unwrap(), ["explicit stop: stop everything (cli)"]);
    let result = d.routine("spectris_farm")["result"].clone();
    assert_eq!((&result["stop"], &result["cause"]), (&json!("manual"), &json!("stop everything (cli)")));
    d.start_farm("gemino_farm");
    assert_eq!(d.owner()["owner"], "spectris_farm");
    d.game.end(json!({}));
    d.wait_for_idle();
}

#[test]
fn stop_everything_with_nothing_running_is_accepted_and_blocks_nothing() {
    let d = Dashboard::new();
    let reply = d.cli(&["stop-everything"]);
    assert_eq!((&reply["accepted"], &reply["reason"]), (&json!(true), &json!("already_idle")));
    d.start_farm("gemino_farm");
    d.game.end(json!({}));
    d.wait_for_idle();
}

/// One request with exactly these headers (Python's HTTPConnection adds Host when none is given).
fn request(port: u16, method: &str, path: &str, payload: Option<&Value>, headers: &[(&str, &str)]) -> (u16, Vec<u8>) {
    let mut headers: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    if !headers.iter().any(|(k, _)| k == "Host") {
        headers.insert(0, ("Host".into(), format!("127.0.0.1:{port}")));
    }
    let body = payload.map(|p| p.to_string()).unwrap_or_default();
    if payload.is_some() {
        headers.push(("Content-Type".into(), "application/json".into()));
        if !headers.iter().any(|(k, _)| k == "Origin") {
            headers.push(("Origin".into(), ORIGIN.into()));
        }
    }
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    for (key, value) in &headers {
        text.push_str(&format!("{key}: {value}\r\n"));
    }
    text.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
    stream.write_all(text.as_bytes()).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let status = String::from_utf8_lossy(&response[..12]).split_whitespace().nth(1).unwrap().parse().unwrap();
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (status, response[split + 4..].to_vec())
}

#[test]
fn the_phone_panel_opens_from_a_link_and_controls_the_desktop_routine() {
    let d = Dashboard::new();
    let port = d.served.port;
    let proxy: Vec<(&str, &str)> = vec![("Host", "workstation.example.ts.net:8447"), ("X-Forwarded-Host", "workstation.example.ts.net:8447"),
                                        ("X-Forwarded-Proto", "https"), ("Tailscale-User-Login", LOGIN)];
    let with = |base: &[(&'static str, &'static str)], extra: &[(&'static str, &'static str)]| {
        let mut headers: Vec<(&str, &str)> = base.iter().filter(|(k, _)| !extra.iter().any(|(e, _)| e == k)).cloned().collect();
        headers.extend(extra.iter().filter(|(_, v)| !v.is_empty()).cloned());
        headers
    };
    let link = with(&proxy, &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "navigate"), ("Sec-Fetch-Dest", "document")]);
    let (status, page) = request(port, "GET", "/", None, &link);
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&page).contains("<title>BSGO Wingman</title>"));
    assert_eq!(request(port, "GET", "/api/manual-actions", None, &link).0, 403);
    assert_eq!(request(port, "GET", "/", None, &with(&link, &[("Sec-Fetch-Dest", "iframe")])).0, 403);
    assert_eq!(request(port, "GET", "/", None, &with(&link, &[("Sec-Fetch-Mode", "cors"), ("Sec-Fetch-Dest", "empty")])).0, 403);
    let rewritten_host: Vec<(&str, &str)> = proxy.iter().filter(|(k, _)| *k != "Host").cloned().collect();
    assert_eq!(request(port, "GET", "/", None, &rewritten_host).0, 200);
    assert_eq!(request(port, "GET", "/api/dock", None, &proxy).0, 403);

    let stop_all = json!({"action": "stop_everything"});
    let start = json!({"action": "start", "routine": "spectris_farm", "request": {"targets": ["Platforms", "Drones"]}});
    let other_user = with(&proxy, &[("Tailscale-User-Login", "another@example.com")]);
    assert_eq!(request(port, "GET", "/", None, &other_user).0, 403);
    assert_eq!(request(port, "POST", "/api/manual-actions", Some(&start), &other_user).0, 403);
    let no_identity: Vec<(&str, &str)> = link.iter().filter(|(k, _)| *k != "Tailscale-User-Login").cloned().collect();
    assert_eq!(request(port, "GET", "/", None, &no_identity).0, 403);
    assert_eq!(request(port, "POST", "/api/startup", Some(&stop_all), &link).0, 403);
    assert_eq!(request(port, "POST", "/api/manual-actions", Some(&start), &with(&proxy, &[("Origin", "https://unrelated.example")])).0, 403);
    assert!(!d.game.started.is_set());

    assert_eq!(request(port, "POST", "/api/manual-actions", Some(&start), &proxy).0, 200);
    assert!(d.game.started.wait(Some(2.)));
    assert_eq!(d.owner()["owner"], "spectris_farm");
    assert_eq!(request(port, "POST", "/api/startup", Some(&stop_all), &proxy).0, 200);
    d.wait_for_idle();
    assert_eq!(*d.game.cancels.lock().unwrap(), ["explicit stop: stop everything"]);
}

// ---------------------------------------------------------------- the runner's own keys

/// One frame as the routines' sources give it.
struct Still {
    sequence: u64,
    at: f64,
    image: RgbImage,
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
    sequence: u64,
}

impl Source for StillSource {
    type Item = Still;
    fn next_sample(&mut self, stop: &Event) -> Result<Option<Still>, String> {
        if self.sequence > 0 && stop.wait(Some(0.02)) {
            return Ok(None);
        }
        self.sequence += 1;
        Ok(Some(Still { sequence: self.sequence, at: bsgo::clock::monotonic(), image: (self.picture)() }))
    }
}

type Made = Arc<Mutex<Vec<Arc<KeyDispatcher>>>>;

/// The routines with a key-recording dispatcher; each dispatcher they make goes into `made`.
fn keyed_routines(picture: Option<Picture>, made: &Made) -> Arc<GuardedManualRoutines<StillSource>> {
    let kept = made.clone();
    let factory: DispatcherFactory = Arc::new(move |backend: Arc<RecordingInputBackend>, _journal| {
        let dispatcher = KeyDispatcher::new(backend);
        kept.lock().unwrap().push(dispatcher.clone());
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    let mut options = RoutinesOptions::<StillSource>::new(factory, PROFILE, "42:17", (4, 3));
    options.scope = "synthetic".into();
    if let Some(picture) = picture {
        options.source_factory = Some(Arc::new(move |_interval| Ok(StillSource { picture: picture.clone(), sequence: 0 })));
    }
    Arc::new(GuardedManualRoutines::new(options).unwrap())
}

fn pressed(made: &Made) -> Vec<String> {
    made.lock().unwrap().iter().flat_map(|d| d.keys()).collect()
}

#[test]
fn stop_movement_sends_one_page_down_when_nothing_runs() {
    let d = Dashboard::new();
    let made = Made::default();
    let runner = keyed_routines(None, &made);
    *d.game.stop_movement.lock().unwrap() = Some(Box::new(move || runner.stop_movement()));
    let reply = d.post(json!({"action": "stop_movement"}));
    assert_eq!(reply["accepted"], true, "{reply}");
    assert_eq!(reply["reason"], "stop_movement_sent");
    assert_eq!(pressed(&made), ["PageDown"]);
    assert_eq!(made.lock().unwrap().len(), 1, "one dispatcher, stopped after the key");
}

#[test]
fn close_map_presses_n_only_while_the_galaxy_map_shows() {
    // Live: Auto-mine's closing N was refused under the map, and with the HUD hidden no
    // routine could start; the map is closed from Wingman instead.
    let d = Dashboard::new();
    let galaxy = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/galaxy_map/map-open-4k.png");
    let flight = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/galaxy_map/flight-hatir-2560.png");
    let made = Made::default();
    let seen = made.clone();
    let picture: Picture = Arc::new(move || if pressed(&seen).is_empty() { galaxy.clone() } else { flight.clone() });
    let runner = keyed_routines(Some(picture), &made);
    *d.game.close_map.lock().unwrap() = Some(Box::new(move || runner.close_map_with(0.)));
    let reply = d.post(json!({"action": "close_map"}));
    assert_eq!(reply["accepted"], true, "{reply}");
    assert_eq!(reply["reason"], "map_closed");
    assert_eq!(pressed(&made), ["N"]);
    let reply = d.post(json!({"action": "close_map"}));
    assert_eq!(reply["reason"], "map_not_open");
    assert_eq!(pressed(&made), ["N"], "no map, no key: N would open it");
}

#[test]
fn stop_movement_lets_running_navigation_brake_on_cancel() {
    let d = Dashboard::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    *d.game.stop_movement.lock().unwrap() = Some(Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }));
    let reply = d.mine("Water");
    assert_eq!(reply["accepted"], true, "{reply}");
    assert!(d.game.started.wait(Some(2.)));
    let reply = d.post(json!({"action": "stop_movement"}));
    assert_eq!(reply["accepted"], true, "{reply}");
    assert_eq!(reply["reason"], "stopping_navigation");
    d.wait_for_idle();
    assert_eq!(*d.game.cancels.lock().unwrap(), ["explicit stop: stop movement"]);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn stop_movement_never_sends_to_another_foreground_window() {
    let d = Dashboard::with(|options| options.activation_ready = Some(Arc::new(|| Some("waiting_for_game_focus".into()))));
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    *d.game.stop_movement.lock().unwrap() = Some(Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }));
    let reply = d.post(json!({"action": "stop_movement"}));
    assert_eq!(reply["accepted"], false);
    assert_eq!(reply["reason"], "waiting_for_game_focus");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------- the event log

#[test]
fn the_event_log_shows_a_run_start_its_stop_and_a_stop_everything_in_order() {
    let d = Dashboard::new();
    d.start_farm("bonamist_farm");
    assert_eq!(d.stop("spectris_farm")["accepted"], true);
    d.wait_for_idle();
    d.post(json!({"action": "stop_everything", "source": "cli"}));
    let rows = d.logged();
    let order = ["run_arming", "run_active", "stop_requested", "run_ended", "stop_everything"];
    let kinds: Vec<&str> = rows.iter().map(|r| r["kind"].as_str().unwrap()).filter(|k| order.contains(k)).collect();
    assert_eq!(kinds, order);
    let run = rows.iter().find(|r| r["kind"] == "run_arming").unwrap();
    assert!(run["run_id"].as_str().unwrap().starts_with("manual-assist-"));
    assert_eq!(run["detail"]["routine"], "spectris_farm");
    assert_eq!(run["detail"]["assessment"]["platform_hp"], 4250);
    // YYYY-MM-DDTHH:MM:SS.mmmZ
    let utc = |text: &str| text.len() == 24 && text.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-', 10 => b == b'T', 13 | 16 => b == b':', 19 => b == b'.', 23 => b == b'Z', _ => b.is_ascii_digit() });
    for row in &rows {
        assert!(utc(row["utc"].as_str().unwrap()), "{:?}", row["utc"]);
        assert!(row["mono"].is_f64());
    }
    let mono: Vec<f64> = rows.iter().map(|r| r["mono"].as_f64().unwrap()).collect();
    let mut sorted = mono.clone();
    sorted.sort_by(f64::total_cmp);
    assert_eq!(mono, sorted);
    assert_eq!(d.ended()[0]["run_id"], run["run_id"]);
    assert_eq!(rows.iter().find(|r| r["kind"] == "stop_everything").unwrap()["detail"]["source"], "stop everything (cli)");
}

#[test]
fn a_user_stop_is_manual_and_a_closing_dashboard_is_auto_with_its_real_cause() {
    // Live 2026-11-24 02:49: the dashboard's capture timed out, its session closed the controller,
    // and the farm it stopped read "canceled: explicit_stop" as if the user had stopped it.
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    d.stop("spectris_farm");
    d.wait_for_idle();
    let manual = d.routine("spectris_farm")["result"].clone();
    d.game.started.clear();
    d.start_farm("gemino_farm");
    let cause = "session ended: source_failure: NativeCaptureError: Window capture timed out";
    d.controller.close(40., Some(cause));
    let auto = d.routine("spectris_farm")["result"].clone();
    let closing = format!("dashboard closing: {cause}");
    assert_eq!((&manual["stop"], &manual["cause"], &manual["reason"]), (&json!("manual"), &json!("cli"), &json!("explicit_stop")));
    assert_eq!((&auto["stop"], &auto["cause"]), (&json!("auto"), &json!(closing)));
    assert_eq!(auto["reason"], json!(closing));
    let ended: Vec<(Value, Value)> = d.ended().iter().map(|r| (r["detail"]["stop"].clone(), r["detail"]["cause"].clone())).collect();
    assert_eq!(ended, [(json!("manual"), json!("cli")), (json!("auto"), json!(closing))]);
}

#[test]
fn a_run_that_fails_on_its_own_is_an_auto_stop_with_the_failure() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    let failure = "RuntimeError: mining_select_not_delivered: skipped_dependency";
    d.game.end(json!({"state": "blocked", "reason": failure}));
    d.wait_for_idle();
    let result = d.routine("spectris_farm")["result"].clone();
    assert_eq!((&result["stop"], &result["cause"]), (&json!("auto"), &json!(failure)));
}

#[test]
fn a_run_ended_by_windows_dropping_input_brings_the_game_forward_and_starts_again() {
    let d = Dashboard::new();
    let launched = d.hand_over();
    assert_eq!(d.mine("Water")["accepted"], true);
    assert!(d.game.started.wait(Some(2.)));
    d.game.end(json!({"state": "blocked", "reason": DROPPED}));
    assert!(d.game.started.wait(Some(3.)), "Auto-mine started again");
    assert_eq!(*d.game.assessment.lock().unwrap(), json!({"resources": ["Water"]}));
    assert_eq!(d.game.forward.load(Ordering::SeqCst), 1);
    assert_eq!(d.owner()["owner"], "auto_mine");
    assert_eq!(d.resume_rows(), [("resume_planned".to_string(), Value::Null), ("resumed".to_string(), Value::Null)]);
    wait_until(|| !d.kinds_of("escalation").is_empty());
    let skipped: Vec<Value> = d.kinds_of("escalation").iter().map(|r| r["detail"]["why"].clone()).collect();
    assert_eq!(skipped, [json!("resumed_by_wingman")]);
    assert!(launched.lock().unwrap().is_empty());
}

#[test]
fn windows_interruptions_restart_a_farm_three_times_in_half_an_hour_then_it_stays_off() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    for cause in ["RuntimeError: target is not the exact foreground window",
                  "NativeCaptureError: Target client rectangle is occluded at a sampled point (2184, 1290) by 'New notification'",
                  DROPPED] {
        d.game.end(json!({"state": "blocked", "reason": cause}));
        assert!(d.game.started.wait(Some(3.)), "{cause}");
    }
    d.game.end(json!({"state": "blocked", "reason": DROPPED}));
    d.wait_for_idle();
    assert_eq!(*d.resume_rows().last().unwrap(), ("resume_skipped".to_string(), json!("limit")));
    assert_eq!(d.game.forward.load(Ordering::SeqCst), 3);
}

#[test]
fn a_stop_while_the_game_is_brought_forward_starts_nothing() {
    let d = Dashboard::new();
    d.game.in_front.clear(); // another window keeps the front
    assert_eq!(d.mine("Tylium")["accepted"], true);
    assert!(d.game.started.wait(Some(2.)));
    d.game.end(json!({"state": "blocked", "reason": DROPPED}));
    d.wait_for_idle();
    assert!(d.game.forwarding.wait(Some(2.)));
    assert_eq!(d.stop("auto_mine")["accepted"], true);
    assert_eq!(d.last_resume_row(), ("resume_skipped".to_string(), json!("stopped")));
    assert!(!d.game.started.is_set());
    assert_eq!(d.owner()["owner"], Value::Null);
}

#[test]
fn stop_everything_while_the_game_is_brought_forward_starts_nothing() {
    let d = Dashboard::new();
    d.game.in_front.clear(); // another window keeps the front
    assert_eq!(d.mine("Tylium")["accepted"], true);
    assert!(d.game.started.wait(Some(2.)));
    d.game.end(json!({"state": "blocked", "reason": DROPPED}));
    d.wait_for_idle();
    assert!(d.game.forwarding.wait(Some(2.)));
    assert_eq!(d.cli(&["stop-everything"])["accepted"], true);
    assert_eq!(d.last_resume_row(), ("resume_skipped".to_string(), json!("stopped")));
    assert!(!d.game.started.is_set());
    assert!(d.routine("auto_mine").get("active").is_none_or(|a| a != true));
}

#[test]
fn threats_user_stops_and_other_failures_are_not_started_again() {
    let d = Dashboard::new();
    for ending in [json!({"reason": "hostile_near: blue enemy at 2427 m"}), json!({"state": "blocked", "reason": "no_rocks_in_view"})] {
        assert_eq!(d.mine("Water")["accepted"], true);
        assert!(d.game.started.wait(Some(2.)));
        d.game.end(ending);
        d.wait_for_idle();
    }
    d.start_farm("gemino_farm");
    assert_eq!(d.stop("spectris_farm")["accepted"], true);
    d.wait_for_idle();
    assert!(d.resume_rows().is_empty());
    assert_eq!(d.game.forward.load(Ordering::SeqCst), 0);
}

#[test]
fn f8_stops_everything_as_a_manual_stop() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    d.served.observer.hotkey_stop_everything().unwrap();
    d.wait_for_idle();
    let result = d.routine("spectris_farm")["result"].clone();
    assert_eq!((&result["stop"], &result["cause"]), (&json!("manual"), &json!("stop everything (F8)")));
}

#[test]
fn log_why_leads_with_how_the_last_run_ended() {
    let d = Dashboard::new();
    d.start_farm("gemino_farm");
    d.controller.close(40., Some("session ended: source_failure: NativeCaptureError: capture timed out"));
    let lines = log(50, None, true, None, Some(&d.events));
    assert!(lines[1].contains("AUTO stop - dashboard closing: session ended: source_failure"), "{}", lines[1]);
    assert!(lines[2..].iter().any(|l| l.contains("run_arming")));
    assert!(lines[2..].iter().any(|l| l.contains("controller_closed")));
    assert!(lines[2..].join("\n").contains("run_ended"));
}

#[test]
fn the_chosen_resources_are_kept() {
    let d = Dashboard::new();
    let chosen = vec!["Water".to_string(), "Titanium".to_string()];
    assert_eq!(d.wingman.resources(&chosen).unwrap()["resources"], json!(chosen));
    assert_eq!(d.status()["mining_resources"], json!(chosen));
}

// ---------------------------------------------------------------- a fresh dashboard

struct CaptureSource(Arc<AtomicU64>);

impl SampleSource for CaptureSource {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<SessionSample>, SourceError> {
        if stop_event.wait(Some(0.05)) {
            return Ok(None);
        }
        let sequence = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        let frame = NativeFrame::new(sequence, 1, "test", bsgo::clock::monotonic(), 4, 3, vec![0u8; 36],
                                     WindowGeometry::new(17, 42, "fixture", (4, 3), (0, 0))).unwrap();
        Ok(Some(Arc::new(frame)))
    }
}

fn hud(sample: &SessionSample) -> Result<RecognitionResult, String> {
    let mut fields = indexmap::IndexMap::new();
    fields.insert("hull_current".to_string(), FieldValue::new(json!(5005), sample.acquired_at).unwrap());
    fields.insert("hull_max".to_string(), FieldValue::new(json!(5005), sample.acquired_at).unwrap());
    Ok(RecognitionResult { frame_size: (4, 3), fields, healthy: true, reason: None })
}

#[test]
fn a_fresh_dashboard_with_a_game_starts_auto_mine_on_the_first_start_request() {
    // The dashboard as Mining Dashboard starts it: the launcher finds the game and attaches.
    let _serial = serial();
    let scratch = Scratch::new();
    let (game, window) = (Game::new(), WindowGeometry::new(17, 42, GAME_TITLE, (2560, 1440), (20, 30)));
    let attached = Arc::new(Event::new());
    let session = {
        let (game, attached) = (game.clone(), attached.clone());
        Arc::new(move |output: &Path, mut args: SessionArgs| {
            // The real session with what the launcher hands it; only the capture, the HUD reading
            // and the routine's body are faked.
            let ready = args.on_ready.take().unwrap();
            let (game, attached) = (game.clone(), attached.clone());
            args.runner = Some(Box::new(move |_provider| game as Arc<dyn Runner>));
            let frames = Arc::new(AtomicU64::new(0));
            args.source_factory = Arc::new(move || Ok(Box::new(CaptureSource(frames.clone())) as Box<dyn SampleSource>));
            args.recognizer_factory = Box::new(|| Ok(Box::new(hud)));
            args.on_ready = Some(Arc::new(move |controller, feed, port| {
                ready(controller, feed, port);
                attached.set();
            }));
            args.shutdown_timeout = 5.;
            run_manual_assist_session(output, args)
        })
    };
    let bound = window.clone();
    let launcher = EasyLauncher::new(&scratch.0, &scratch.0.join("runs"), LauncherOptions {
        discover: { let window = window.clone(); Arc::new(move || Ok(vec![Candidate::Window(window.clone())])) },
        binding: Arc::new(move |_, _, _, _| Ok(Binding {
            geometry: bound.clone(),
            source: Arc::new(|_, _| Err(Exception::runtime("the session's capture is faked"))),
            recognizer: Arc::new(|_| Ok(Box::new(hud))),
            dispatcher: Arc::new(|_, _| Err(Exception::runtime("no input in tests"))),
            ready: Arc::new(|| None),
            handover: None,
        })),
        session_runner: session,
        synthetic: true,
        fit_window: Arc::new(|_, _| panic!("no resize in this test")),
        place_window: Arc::new(|_| false),
    }).unwrap();
    let adapters = Adapters { action_adapter: Some(launcher.clone() as Arc<dyn ActionAdapter>),
                              startup_adapter: Some(launcher.clone() as Arc<dyn StartupAdapter>), ..Default::default() };
    let served = Served::new(make_server(&scratch.0.join("runs"), 0, adapters).unwrap());
    let client = client(served.port);
    assert_eq!(client.post("/api/startup", &json!({"action": "retry_connection"})).unwrap()["accepted"], true);
    assert!(attached.wait(Some(3.)));
    assert_eq!(client.status().unwrap()["phase"], "connected");
    let reply = client.post("/api/manual-actions", &json!({"action": "start", "routine": "auto_mine",
                                                           "request": {"resources": ["Water"]}})).unwrap();
    assert_eq!(reply["accepted"], true, "{reply}");
    assert!(game.started.wait(Some(2.)));
    assert_eq!(*game.assessment.lock().unwrap(), json!({"resources": ["Water"]}));
    assert_eq!(client.status().unwrap()["owner"]["owner"], "auto_mine");
    game.end(json!({}));
    assert!(launcher.close(10.));
    drop(served);
}
