//! test_observer_ui.py (every case), the RouteTests of test_side_panel.py and every case of
//! test_cockpit_contract.py, against the Rust dashboard server on a free port.

use bsgo::exception::Exception;
use bsgo::hotkeys::HotkeyEvents;
use bsgo::manual_assist::{ManualAssistController, Options, RunArgs, Runner};
use bsgo::observer_ui::{ActionAdapter, Adapters, DashboardServer, ModeController, ObservationAdapter, ObserverIndex, Py,
                        StartupAdapter, dock_html_path, html_path, make_server};
use bsgo::pyjson;
use bsgo::side_panel::{Follower, SidePanel};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::sync::Event;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-observer-ui-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, pyjson::dumps(value, pyjson::DEFAULT).unwrap()).unwrap();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// test_observer_ui.package
fn package(root: &Path, name: &str, finished: bool, worker: bool, phase: &str) -> PathBuf {
    let run = root.join(name);
    std::fs::create_dir_all(run.join("frames")).unwrap();
    std::fs::create_dir_all(run.join("failed-recognition")).unwrap();
    write_json(&run.join("manifest.json"), &json!({"mode": "fixture_probe", "code_revision": "abc123", "run_id": name}));
    write_json(&run.join("status.json"), &json!({"run_id": name, "mode": "fixture_probe", "worker": {"running": worker},
        "execution": {"phase": phase, "processing": "fresh image", "waiting_for": "range 800", "expected_next_step": "PageDown",
            "first_blocker": null, "last_input_intent": {"kind": "wheel"}, "last_input_delivery": {"outcome": "injected"},
            "last_confirmed_effect": {"speed": 5.0}},
        "observation": {"sequence": 2, "fields": {"speed": {"value": 5.0, "valid": true, "fresh": true,
            "observed_in_current_image": true}}},
        "last_retained_frame": {"path": "frames/observation-00000002.png", "state": "written"}}));
    std::fs::write(run.join("frames").join("observation-00000001.png"), b"\x89PNG\r\n\x1a\nolder").unwrap();
    std::fs::write(run.join("frames").join("observation-00000002.png"), b"\x89PNG\r\n\x1a\nlatest").unwrap();
    std::fs::write(run.join("failed-recognition").join("observation-00000001.png"), b"\x89PNG\r\n\x1a\nfailed").unwrap();
    write_json(&run.join("failed-recognition").join("observation-00000001.json"), &json!({
        "recognition_failures": {"speed": "bad_glyph"},
        "snapshot": {"fields": {"speed": {"valid": false, "reason": "bad_glyph"}}}}));
    if finished {
        write_json(&run.join("report.json"), &json!({"lifecycle": "finalized", "complete_diagnostics": true,
            "result": {"state": "proved", "reason": "done", "motion": [{"portrait": (0..144).collect::<Vec<_>>()}]},
            "shutdown": {"worker": true}}));
    }
    run
}

fn simple_package(root: &Path, name: &str) -> PathBuf {
    package(root, name, false, true, "capturing")
}

// ------------------------------------------------------------ HTTP client

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn exchange(port: u16, method: &str, path: &str, headers: &[(&str, String)], body: &[u8]) -> Reply {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Host")) {
        text.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    if method == "POST" {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("\r\n");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(text.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap_or_else(|e| panic!("{e} after {} bytes: {text}", raw.len()));
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("a response");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Reply { status, headers, body: raw[split + 4..].to_vec() }
}

struct Running {
    port: u16,
}

impl Running {
    fn start(server: DashboardServer) -> Running {
        let port = server.server_port();
        std::thread::spawn(move || server.serve_forever());
        Running { port }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn get(&self, path: &str) -> Reply {
        exchange(self.port, "GET", path, &[], b"")
    }

    fn get_with(&self, path: &str, headers: &[(&str, String)]) -> Reply {
        exchange(self.port, "GET", path, headers, b"")
    }

    fn post(&self, path: &str, payload: &Value) -> (u16, Value) {
        self.post_with(path, payload, &[])
    }

    /// Python's `Request(..., headers={"Content-Type": ..., "Origin": base, **headers})`.
    fn post_with(&self, path: &str, payload: &Value, extra: &[(&str, String)]) -> (u16, Value) {
        let mut headers = vec![("Content-Type", "application/json".to_string()), ("Origin", self.base())];
        for (name, value) in extra {
            match headers.iter_mut().find(|(k, _)| k == name) {
                Some(slot) => slot.1 = value.clone(),
                None => headers.push((name, value.clone())),
            }
        }
        let reply = exchange(self.port, "POST", path, &headers, pyjson::dumps(payload, pyjson::DEFAULT).unwrap().as_bytes());
        (reply.status, reply.json())
    }
}

fn serve(directory: &Path, adapters: Adapters) -> Running {
    Running::start(make_server(directory, 0, adapters).unwrap())
}

// ------------------------------------------------------------ index

#[test]
fn missing_runs_root_is_not_created_by_read_only_observer() {
    let scratch = Scratch::new();
    let missing = scratch.0.join("not-created");
    let index = ObserverIndex::new(&missing);
    assert_eq!(index.runs(60).unwrap(), Vec::<Value>::new());
    assert!(index.detail(None).unwrap().is_none());
    assert!(!missing.exists());
}

/// The user (2026-12-22): "Always recharge rocket ammo"; auto-repair already had this rule.
#[test]
fn every_start_turns_auto_repair_and_ammo_restock_on() {
    let scratch = Scratch::new();
    for name in ["auto-repair.json", "ammo-restock.json"] {
        write_json(&scratch.0.join(name), &json!({"enabled": false}));
    }
    let server = serve(&scratch.0, Adapters::default());
    for path in ["/api/auto-repair", "/api/ammo-restock"] {
        assert_eq!(server.get_with(path, &[]).json(), json!({"enabled": true}), "{path}");
    }
}

#[test]
fn index_uses_status_mtime_and_never_labels_completed_run_live() {
    let scratch = Scratch::new();
    package(&scratch.0, "older", true, true, "capturing");
    std::thread::sleep(Duration::from_millis(20));
    package(&scratch.0, "newer", false, true, "braking");
    let index = ObserverIndex::new(&scratch.0);
    let names: Vec<Value> = index.runs(60).unwrap().iter().take(2).map(|r| r["name"].clone()).collect();
    assert_eq!(names, vec![json!("newer"), json!("older")]);
    let live = index.detail(None).unwrap().unwrap();
    assert_eq!(live["run"], json!("newer"));
    assert_eq!(live["lifecycle"], json!("live"));
    assert_eq!(live["status"]["execution"]["phase"], json!("braking"));
    assert_eq!(live["latest_image"], json!("frames/observation-00000002.png"));
    assert_eq!(live["first_failure"]["recognition_failures"], json!({"speed": "bad_glyph"}));
    let last = index.detail(Some("older")).unwrap().unwrap();
    assert_eq!(last["lifecycle"], json!("finalized"));
    assert_eq!(last["report"]["present"], json!(true));
    assert_eq!(last["report"]["result"]["state"], json!("proved"));
    assert!(last["report"]["result"].get("motion").is_none());
}

#[test]
fn monotonic_age_and_stale_unfinalized_state() {
    let scratch = Scratch::new();
    let run = simple_package(&scratch.0, "stale");
    let old = SystemTime::now() - Duration::from_secs(20);
    std::fs::File::options().write(true).open(run.join("status.json")).unwrap().set_modified(old).unwrap();
    let index = ObserverIndex::new(&scratch.0);
    let first = index.detail(Some("stale")).unwrap().unwrap();
    let second = index.detail(Some("stale")).unwrap().unwrap();
    assert_eq!(first["lifecycle"], json!("stale"));
    assert!(second["status_age_seconds"].as_f64().unwrap() >= first["status_age_seconds"].as_f64().unwrap());
}

#[test]
fn server_exposes_page_status_and_only_run_local_images() {
    let scratch = Scratch::new();
    simple_package(&scratch.0, "alpha");
    std::fs::write(scratch.0.join("secret.png"), b"secret").unwrap();
    let server = serve(&scratch.0, Adapters::default());
    let page = server.get("/");
    assert_eq!(page.status, 200);
    let html = String::from_utf8(page.body.clone()).unwrap();
    assert!(html.contains("Show retained images") && html.contains("Latest automatically"));
    assert!(page.header("Cache-Control").unwrap().contains("no-store"));
    assert_eq!(server.get("/api/runs").json()["runs"][0]["name"], json!("alpha"));
    let detail = server.get("/api/status").json();
    assert_eq!(detail["status"]["execution"]["processing"], json!("fresh image"));
    assert_eq!(detail["run"], json!("alpha"));
    let path = "/api/image?run=alpha&path=frames%2Fobservation-00000002.png";
    let image = server.get(path);
    assert!(image.body.ends_with(b"latest"));
    assert_eq!(image.header("Content-Type"), Some("image/png"));
    let sidecar = server.get("/api/sidecar?run=alpha&path=failed-recognition%2Fobservation-00000001.json").json();
    assert_eq!(sidecar["recognition_failures"]["speed"], json!("bad_glyph"));
    for forbidden in ["/api/image?run=alpha&path=..%2Fsecret.png", "/api/image?run=alpha&path=frames%2F..%2F..%2Fsecret.png",
                      "/api/image?run=alpha&path=report.json", "/api/status?run=..%2Fsecret"] {
        assert_eq!(server.get(forbidden).status, 404, "{forbidden}");
    }
    assert_eq!(server.get_with(path, &[("Sec-Fetch-Site", "cross-site".into())]).status, 403);
    assert_eq!(server.get_with(path, &[("Host", "untrusted.example".into())]).status, 403);
}

#[test]
fn symlink_to_outside_run_is_not_served() {
    let scratch = Scratch::new();
    let run = simple_package(&scratch.0, "alpha");
    let outside = scratch.0.join("secret.png");
    std::fs::write(&outside, b"secret").unwrap();
    std::os::windows::fs::symlink_file(&outside, run.join("frames").join("observation-00000003.png"))
        .expect("symlinks need Windows Developer Mode");
    let index = ObserverIndex::new(&scratch.0);
    assert!(ObserverIndex::image_path(&run, &json!("frames/observation-00000003.png")).is_none());
    assert_eq!(index.detail(Some("alpha")).unwrap().unwrap()["latest_image"], json!("frames/observation-00000002.png"));
}

#[test]
fn symlink_directory_escape_rejects_image_sidecar_and_detail() {
    let scratch = Scratch::new();
    let run = simple_package(&scratch.0, "alpha");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("observation-00000001.png"), b"private").unwrap();
    std::fs::write(outside.join("observation-00000001.json"), b"{\"private\":true}").unwrap();
    for folder in ["frames", "failed-recognition"] {
        std::fs::rename(run.join(folder), run.join(format!("{folder}-old"))).unwrap();
        std::os::windows::fs::symlink_dir(&outside, run.join(folder)).expect("symlinks need Windows Developer Mode");
    }
    let index = ObserverIndex::new(&scratch.0);
    assert!(ObserverIndex::image_path(&run, &json!("frames/observation-00000001.png")).is_none());
    assert!(ObserverIndex::sidecar_path(&run, &json!("failed-recognition/observation-00000001.json")).is_none());
    assert!(index.detail(Some("alpha")).unwrap().unwrap()["first_failure"].is_null());
}

#[test]
fn synthetic_never_becomes_automatic_latest() {
    let scratch = Scratch::new();
    simple_package(&scratch.0, "real");
    std::thread::sleep(Duration::from_millis(20));
    let demo = simple_package(&scratch.0, "synthetic-demo");
    let mut manifest = read_json(&demo.join("manifest.json"));
    manifest["synthetic"] = json!(true);
    write_json(&demo.join("manifest.json"), &manifest);
    let index = ObserverIndex::new(&scratch.0);
    assert_eq!(index.runs(60).unwrap()[0]["name"], json!("synthetic-demo"));
    assert_eq!(index.runs(60).unwrap()[0]["synthetic"], json!(true));
    assert_eq!(index.detail(None).unwrap().unwrap()["run"], json!("real"));
    assert_eq!(index.detail(Some("synthetic-demo")).unwrap().unwrap()["run"], json!("synthetic-demo"));
}

#[test]
fn first_rejection_reference_precedes_earlier_benign_failure() {
    let scratch = Scratch::new();
    let run = package(&scratch.0, "alpha", true, true, "capturing");
    std::fs::write(run.join("failed-recognition").join("observation-00000002.png"), b"rejection").unwrap();
    std::fs::write(run.join("failed-recognition").join("observation-00000002.json"), b"{}").unwrap();
    let mut report = read_json(&run.join("report.json"));
    let result = report["result"].as_object_mut().unwrap();
    result.insert("state".into(), json!("blocked"));
    result.insert("first_blocker".into(), json!("invalid_target_identity"));
    result.insert("first_rejection".into(), json!({"read_error": "RuntimeError: invalid_target_identity",
        "image_reference": "failed-recognition/observation-00000002.png",
        "sidecar_reference": "failed-recognition/observation-00000002.json",
        "fields": {"target_current_hp": {"reason": "invalid_target_hp_separator"}}}));
    write_json(&run.join("report.json"), &report);
    let detail = ObserverIndex::new(&scratch.0).detail(Some("alpha")).unwrap().unwrap();
    assert_eq!(detail["first_failure"]["image"], json!("failed-recognition/observation-00000002.png"));
    assert_eq!(detail["first_failure"]["field_reasons"], json!({"target_current_hp": "invalid_target_hp_separator"}));
    assert_eq!(detail["report"]["result"]["first_blocker"], json!("invalid_target_identity"));
}

#[test]
fn canceled_passive_package_keeps_partial_coverage_separate() {
    let scratch = Scratch::new();
    let run = package(&scratch.0, "passive", true, true, "capturing");
    let mut manifest = read_json(&run.join("manifest.json"));
    manifest["mode"] = json!("synthetic_passive_observer");
    manifest["synthetic"] = json!(true);
    write_json(&run.join("manifest.json"), &manifest);
    let mut status = read_json(&run.join("status.json"));
    let execution = status["execution"].as_object_mut().unwrap();
    execution.insert("phase".into(), json!("canceled"));
    execution.insert("reason".into(), json!("cancel_requested"));
    execution.insert("first_blocker".into(), json!("cancel_requested"));
    status["frames"] = json!({"accepted": 64, "written": 64, "budget_skipped": 7, "dropped": 0, "unwritten": 0, "error": null});
    status["trace"] = json!({"dropped": 0, "unwritten": 0, "error": null});
    status["status_write_errors"] = json!(0);
    status["result"] = json!({"state": "canceled", "reason": "cancel_requested"});
    write_json(&run.join("status.json"), &status);
    let mut report = read_json(&run.join("report.json"));
    report["result"] = json!({"state": "canceled", "reason": "cancel_requested"});
    report["complete_diagnostics"] = json!(false);
    write_json(&run.join("report.json"), &report);
    let detail = ObserverIndex::new(&scratch.0).detail(Some("passive")).unwrap().unwrap();
    assert_eq!(detail["lifecycle"], json!("finalized"));
    assert_eq!(detail["status"]["execution"]["phase"], json!("canceled"));
    assert_eq!(detail["report"]["result"]["state"], json!("canceled"));
    assert_eq!(detail["report"]["complete_diagnostics"], json!(false));
    assert_eq!(detail["status"]["frames"]["budget_skipped"], json!(7));
    assert_eq!(detail["status"]["frames"]["dropped"], json!(0));
}

// ------------------------------------------------------------ mode and actions

#[test]
fn mode_request_without_controller_never_claims_autopilot() {
    let scratch = Scratch::new();
    let server = serve(&scratch.0, Adapters::default());
    let initial = server.get("/api/control-mode").json();
    assert_eq!(initial["actual_mode"], json!("manual"));
    assert_eq!(initial["app_control_enabled"], json!(false));
    let (code, rejected) = server.post("/api/control-mode", &json!({"mode": "autopilot"}));
    assert_eq!(code, 409);
    assert_eq!(rejected["accepted"], json!(false));
    assert_eq!(rejected["state"]["actual_mode"], json!("manual"));
    assert_eq!(rejected["state"]["requested_mode"], json!("autopilot"));
    assert_eq!(rejected["state"]["pending"], json!(false));
    assert_eq!(rejected["state"]["last_ack"]["reason"], json!("autopilot_controller_not_attached"));
    assert_eq!(server.post_with("/api/control-mode", &json!({"mode": "autopilot"}), &[("Sec-Fetch-Site", "cross-site".into())]).0, 403);
    assert_eq!(server.post_with("/api/control-mode", &json!({"mode": "autopilot"}), &[("Origin", "http://bad.example".into())]).0, 403);
    let (code, manual) = server.post("/api/control-mode", &json!({"mode": "manual"}));
    assert_eq!(code, 200);
    assert_eq!(manual["state"]["actual_mode"], json!("manual"));
}

struct FakeController {
    state: Mutex<(String, bool, Value)>,
}

impl ModeController for FakeController {
    fn snapshot(&self) -> Py<Value> {
        let (actual, pending, ack) = self.state.lock().unwrap().clone();
        let reason = ack.get("reason").cloned().unwrap_or(Value::Null);
        Ok(json!({"actual_mode": actual, "requested_mode": "autopilot", "pending": pending,
                  "app_control_enabled": actual == "autopilot", "decisions_enabled": actual == "autopilot",
                  "attached_controller": "fake", "autopilot_available": true, "reason": reason,
                  "handover_blocker": reason, "last_ack": ack}))
    }

    fn request(&self, _mode: &str) -> Py<Value> {
        self.state.lock().unwrap().1 = true;
        Ok(json!({"accepted": false, "state": self.snapshot()?, "reason": null}))
    }
}

#[test]
fn attached_controller_ack_is_sole_source_of_actual_mode() {
    let scratch = Scratch::new();
    let controller = Arc::new(FakeController { state: Mutex::new(("manual".into(), false, Value::Null)) });
    let server = serve(&scratch.0, Adapters { mode_controller: Some(controller.clone()), ..Adapters::default() });
    let (code, pending) = server.post("/api/control-mode", &json!({"mode": "autopilot"}));
    assert_eq!(code, 202);
    assert_eq!(pending["state"]["actual_mode"], json!("manual"));
    assert_eq!(pending["state"]["pending"], json!(true));
    *controller.state.lock().unwrap() = ("manual".into(), false, json!({"accepted": false, "reason": "readiness_rejected"}));
    let rejected = server.get("/api/control-mode").json();
    assert_eq!(rejected["actual_mode"], json!("manual"));
    assert_eq!(rejected["last_ack"]["reason"], json!("readiness_rejected"));
    assert_eq!(server.post("/api/control-mode", &json!({"mode": "autopilot"})).0, 202);
    // explicit fake controller acknowledgment
    *controller.state.lock().unwrap() = ("autopilot".into(), false, json!({"accepted": true, "reason": null}));
    let acknowledged = server.get("/api/control-mode").json();
    assert_eq!(acknowledged["actual_mode"], json!("autopilot"));
    assert_eq!(acknowledged["app_control_enabled"], json!(true));
}

#[test]
fn manual_actions_reject_invalid_unattached_and_cross_origin_posts() {
    let scratch = Scratch::new();
    let server = serve(&scratch.0, Adapters::default());
    let state = server.get("/api/manual-actions").json();
    let startup = server.get("/api/startup").json();
    assert_eq!(startup["phase"], json!("unattached"));
    assert_eq!(state["actual_mode"], json!("manual"));
    assert!(state["server_monotonic"].is_f64());
    for name in ["scan_nearby_unscanned", "auto_scan_selected", "scan_selected", "approach_current_target"] {
        assert_eq!(state["routines"][name]["ready"], json!(false), "{name}");
    }
    assert_eq!(state["routines"]["auto_scan_selected"]["kind"], json!("toggle"));
    let post = |payload: Value| server.post("/api/manual-actions", &payload);
    assert_eq!(post(json!({"action": "mine", "routine": "scan_nearby_unscanned"})).0, 400);
    assert_eq!(post(json!({"action": "start", "routine": "unlisted"})).0, 400);
    assert_eq!(post(json!({"action": "start", "routine": "scan_nearby_unscanned", "request": []})).0, 400);
    assert_eq!(server.post_with("/api/manual-actions", &json!({"action": "start", "routine": "scan_nearby_unscanned"}),
                                &[("Origin", "http://bad.example".into())]).0, 403);
    assert_eq!(post(json!({"action": "start", "routine": "scan_selected"})).0, 409);
    assert_eq!(post(json!({"action": "start", "routine": "auto_scan_selected"})).0, 409);
    let (code, blocked) = post(json!({"action": "start", "routine": "scan_nearby_unscanned"}));
    assert_eq!(code, 409);
    assert_eq!(blocked["reason"], json!("controller_not_attached"));
    assert!(blocked["state"]["ownership"]["owner"].is_null());
}

/// A fake action adapter: its snapshot is built from shared state by the test.
struct Actions<S: Send + 'static> {
    state: Mutex<S>,
    snapshot: fn(&S) -> Value,
    start: fn(&mut S, &str) -> Py<Value>,
    stop: fn(&mut S, &str) -> Value,
}

impl<S: Send + 'static> Actions<S> {
    fn lock(&self) -> MutexGuard<'_, S> {
        self.state.lock().unwrap()
    }
}

impl<S: Send + 'static> ObservationAdapter for Actions<S> {}

impl<S: Send + 'static> ActionAdapter for Actions<S> {
    fn actions_snapshot(&self) -> Py<Value> {
        Ok((self.snapshot)(&self.lock()))
    }

    fn start_action(&self, name: &str, _request: Value) -> Py<Value> {
        let mut state = self.lock();
        let mut decision = (self.start)(&mut state, name)?;
        if decision.get("state").is_none() {
            return Ok(decision);
        }
        decision["state"] = (self.snapshot)(&state);
        Ok(decision)
    }

    fn stop_action(&self, name: &str, _source: Option<&str>) -> Py<Value> {
        let mut state = self.lock();
        let mut decision = (self.stop)(&mut state, name);
        decision["state"] = (self.snapshot)(&state);
        Ok(decision)
    }
}

#[derive(Default)]
struct Ownership {
    owner: Option<String>,
    state: String,
    starts: usize,
}

#[test]
fn manual_action_ownership_serializes_conflicts_and_stop() {
    let scratch = Scratch::new();
    let actions = Arc::new(Actions {
        state: Mutex::new(Ownership { owner: None, state: "idle".into(), starts: 0 }),
        snapshot: |s: &Ownership| json!({"actual_mode": "manual", "app_control_enabled": s.owner.is_some(),
            "ownership": {"owner": s.owner, "state": s.state, "input_scope": if s.owner.is_some() { json!("navigation") } else { Value::Null },
                          "run_id": "fake"},
            "routines": {"scan_nearby_unscanned": {"available": true, "ready": true, "reason": null},
                         "scan_selected": {"available": true, "ready": true, "reason": null},
                         "approach_current_target": {"available": true, "ready": true, "reason": null}}}),
        start: |s: &mut Ownership, name: &str| {
            s.starts += 1;
            std::thread::sleep(Duration::from_millis(40));
            s.owner = Some(name.into());
            s.state = "active".into();
            Ok(json!({"accepted": true, "reason": null, "state": {}}))
        },
        stop: |s: &mut Ownership, _name: &str| {
            s.state = "stopping".into();
            json!({"accepted": true, "reason": null})
        },
    });
    let server = Arc::new(serve(&scratch.0, Adapters { action_adapter: Some(actions.clone()), ..Adapters::default() }));
    let post = |server: &Running, action: &str, routine: &str| {
        server.post("/api/manual-actions", &json!({"action": action, "routine": routine, "request": {}})).0
    };
    let barrier = Arc::new(Barrier::new(3));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let threads: Vec<_> = ["scan_nearby_unscanned", "approach_current_target"].into_iter().map(|name| {
        let (barrier, replies, server) = (barrier.clone(), replies.clone(), server.clone());
        std::thread::spawn(move || {
            barrier.wait();
            let code = post(&server, "start", name);
            replies.lock().unwrap().push(code);
        })
    }).collect();
    barrier.wait();
    for thread in threads {
        thread.join().unwrap();
    }
    let mut codes = replies.lock().unwrap().clone();
    codes.sort();
    assert_eq!(codes, vec![200, 409]);
    assert_eq!(actions.lock().starts, 1);
    let owner = actions.lock().owner.clone().unwrap();
    let other = if owner == "scan_nearby_unscanned" { "approach_current_target" } else { "scan_nearby_unscanned" };
    assert_eq!(post(&server, "stop", other), 409);
    assert_eq!(post(&server, "stop", &owner), 200);
    assert_eq!(actions.lock().state, "stopping");
    assert_eq!(post(&server, "start", other), 409);
    let mode = server.get("/api/control-mode").json();
    assert_eq!(mode["actual_mode"], json!("manual"));
    assert_eq!(mode["app_control_enabled"], json!(true));
    assert_eq!(mode["mission_decisions_owner"], json!("human"));
    assert_eq!(mode["routine_ownership"]["owner"], json!(owner));
    let (code, manual) = server.post("/api/control-mode", &json!({"mode": "manual"}));
    assert_eq!(code, 200);
    assert_eq!(manual["state"]["actual_mode"], json!("manual"));
    assert_eq!(actions.lock().owner.as_deref(), Some(owner.as_str()));
    assert_eq!(actions.lock().state, "stopping");
}

fn refuse_start(_: &mut bool, _: &str) -> Py<Value> {
    panic!("competing start reached native adapter")
}

#[test]
fn waiting_scan_without_input_lease_can_stop_but_blocks_new_start() {
    let scratch = Scratch::new();
    let adapter = Arc::new(Actions {
        state: Mutex::new(false),
        snapshot: |stopped: &bool| json!({"actual_mode": "manual", "ownership": {"owner": null, "state": "idle", "input_scope": null},
            "routines": {"scan_nearby_unscanned": {"active": !stopped, "state": "waiting_for_ship_stop"},
                         "approach_current_target": {"active": false, "ready": true}}}),
        start: refuse_start,
        stop: |stopped: &mut bool, _| {
            *stopped = true;
            json!({"accepted": true, "reason": null})
        },
    });
    let server = serve(&scratch.0, Adapters { action_adapter: Some(adapter.clone()), ..Adapters::default() });
    let post = |action: &str, routine: &str| server.post("/api/manual-actions", &json!({"action": action, "routine": routine}));
    assert_eq!(post("start", "approach_current_target").0, 409);
    let (code, stopped) = post("stop", "scan_nearby_unscanned");
    assert_eq!(code, 200);
    assert!(*adapter.lock());
    assert_eq!(stopped["state"]["routines"]["scan_nearby_unscanned"]["active"], json!(false));
}

struct AutoScan {
    active: bool,
    directory: PathBuf,
}

#[test]
fn auto_scan_waits_without_lease_and_saved_run_link_is_confined() {
    let scratch = Scratch::new();
    let run = package(&scratch.0, "auto-scan-run", true, true, "capturing");
    let adapter = Arc::new(Actions {
        state: Mutex::new(AutoScan { active: true, directory: run }),
        snapshot: |s: &AutoScan| json!({"actual_mode": "manual", "ownership": {"owner": null, "state": "idle", "input_scope": null},
            "routines": {"auto_scan_selected": {"active": s.active, "kind": "toggle", "state": "waiting",
                                                "waiting_for": "stationary_ship_required"},
                         "approach_current_target": {"active": false, "available": true, "ready": true}},
            "last_input_intent": {"kind": "key", "key": "Z"}, "last_input_delivery": {"outcome": "injected"},
            "last_confirmed_effect": {"effect": "scan_result_unverified"},
            "action_artifacts": {"directory": s.directory.to_string_lossy(),
                                 "status": s.directory.join("status.json").to_string_lossy()}}),
        start: |_: &mut AutoScan, _: &str| panic!("competing start reached adapter"),
        stop: |s: &mut AutoScan, _| {
            s.active = false;
            json!({"accepted": true, "reason": "toggle_disabled"})
        },
    });
    let server = serve(&scratch.0, Adapters { action_adapter: Some(adapter.clone()), ..Adapters::default() });
    let post = |action: &str, routine: &str| server.post("/api/manual-actions", &json!({"action": action, "routine": routine})).0;
    let state = server.get("/api/manual-actions").json();
    assert_eq!(state["action_artifacts"]["run"], json!("auto-scan-run"));
    assert_eq!(state["routines"]["auto_scan_selected"]["waiting_for"], json!("stationary_ship_required"));
    assert_eq!(state["last_input_delivery"]["outcome"], json!("injected"));
    assert_eq!(post("start", "approach_current_target"), 409);
    assert_eq!(post("stop", "auto_scan_selected"), 200);
    assert!(!adapter.lock().active);
    adapter.lock().directory = scratch.0.parent().unwrap().join("outside-action");
    assert!(server.get("/api/manual-actions").json()["action_artifacts"].get("run").is_none());
}

struct Mode {
    state: Mutex<(String, bool)>,
}

impl ModeController for Mode {
    fn snapshot(&self) -> Py<Value> {
        let (actual, pending) = self.state.lock().unwrap().clone();
        Ok(json!({"actual_mode": actual, "pending": pending, "reason": null}))
    }

    fn request(&self, _mode: &str) -> Py<Value> {
        panic!("mode request not part of this test")
    }
}

#[derive(Default)]
struct Owner {
    owner: Option<String>,
    starts: usize,
    stopped: bool,
}

#[test]
fn manual_start_rejects_autopilot_or_pending_mode_but_stop_still_works() {
    let scratch = Scratch::new();
    let mode = Arc::new(Mode { state: Mutex::new(("autopilot".into(), false)) });
    let actions = Arc::new(Actions {
        state: Mutex::new(Owner::default()),
        snapshot: |s: &Owner| json!({"actual_mode": "manual",
            "ownership": {"owner": s.owner, "state": if s.owner.is_some() { "active" } else { "idle" }},
            "routines": {"scan_selected": {"active": s.owner.as_deref() == Some("scan_selected"), "ready": true, "available": true}}}),
        start: |s: &mut Owner, _| {
            s.starts += 1;
            panic!("start must not reach adapter")
        },
        stop: |s: &mut Owner, _| {
            s.stopped = true;
            s.owner = None;
            json!({"accepted": true, "reason": "stopping"})
        },
    });
    let server = serve(&scratch.0, Adapters { mode_controller: Some(mode.clone()), action_adapter: Some(actions.clone()),
                                              ..Adapters::default() });
    let post = |action: &str| server.post("/api/manual-actions", &json!({"action": action, "routine": "scan_selected"}));
    assert_eq!(server.get("/api/manual-actions").json()["actual_mode"], json!("autopilot"));
    assert_eq!(post("start").1["reason"], json!("manual_mode_required"));
    *mode.state.lock().unwrap() = ("manual".into(), true);
    assert_eq!(post("start").1["reason"], json!("manual_mode_required"));
    assert_eq!(actions.lock().starts, 0);
    actions.lock().owner = Some("scan_selected".into());
    let (code, stopped) = post("stop");
    assert_eq!(code, 200);
    assert!(actions.lock().stopped);
    assert_eq!(stopped["state"]["actual_mode"], json!("manual"));
}

/// test_startup_connection_guard_and_stop_everything's adapter: launcher and actions in one.
#[derive(Default)]
struct Launcher {
    phase: Mutex<String>,
    retry_count: AtomicUsize,
    owner: Mutex<Option<String>>,
    focus_enabled: AtomicBool,
    stopped_by: Mutex<Option<String>>,
}

impl Launcher {
    fn connected(&self) -> bool {
        *self.phase.lock().unwrap() == "connected"
    }
}

impl StartupAdapter for Launcher {
    fn startup_snapshot(&self) -> Py<Value> {
        let connected = self.connected();
        Ok(json!({"protocol": "bsgo-manual-assist-launcher-v1", "instance_id": "fixture",
                  "phase": *self.phase.lock().unwrap(), "reason": null,
                  "game": if connected { json!({"connection_id": "game-one"}) } else { Value::Null },
                  "focus_handover": {"enabled": self.focus_enabled.load(Ordering::SeqCst), "available": connected,
                                     "reason": if connected { Value::Null } else { json!("game_not_connected") }}}))
    }

    fn retry_connection(&self) -> Py<Value> {
        self.retry_count.fetch_add(1, Ordering::SeqCst);
        *self.phase.lock().unwrap() = "connected".into();
        Ok(json!({"accepted": true, "reason": "read_only_connection_checked"}))
    }

    fn set_focus_handover(&self, enabled: &Value) -> Py<Value> {
        if !self.connected() {
            return Ok(json!({"accepted": false, "reason": "game_not_connected"}));
        }
        self.focus_enabled.store(enabled == &json!(true), Ordering::SeqCst);
        Ok(json!({"accepted": true, "reason": "focus_preference_updated"}))
    }
}

impl ObservationAdapter for Launcher {}

impl ActionAdapter for Launcher {
    fn actions_snapshot(&self) -> Py<Value> {
        let owner = self.owner.lock().unwrap().clone();
        Ok(json!({"actual_mode": "manual", "ownership": {"owner": owner, "state": if owner.is_some() { "active" } else { "idle" }},
                  "routines": {"scan_selected": {"available": true, "ready": true,
                                                 "active": owner.as_deref() == Some("scan_selected")}}}))
    }

    fn start_action(&self, name: &str, _request: Value) -> Py<Value> {
        *self.owner.lock().unwrap() = Some(name.into());
        Ok(json!({"accepted": true, "reason": "started"}))
    }

    fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
        *self.owner.lock().unwrap() = None;
        Ok(json!({"accepted": true, "reason": "stopping"}))
    }

    fn has_stop_everything(&self) -> bool {
        true
    }

    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        *self.owner.lock().unwrap() = None;
        *self.stopped_by.lock().unwrap() = Some(source.into());
        Some(Ok(json!({"accepted": true, "reason": "stopping"})))
    }
}

#[test]
fn startup_connection_guard_and_stop_everything() {
    let scratch = Scratch::new();
    let adapter = Arc::new(Launcher { phase: Mutex::new("waiting_for_game".into()), ..Launcher::default() });
    let server = serve(&scratch.0, Adapters { action_adapter: Some(adapter.clone()), startup_adapter: Some(adapter.clone()),
                                              ..Adapters::default() });
    let initial = server.get("/api/startup").json();
    assert_eq!(initial["phase"], json!("waiting_for_game"));
    assert_eq!(adapter.retry_count.load(Ordering::SeqCst), 0);
    assert_eq!(server.post_with("/api/startup", &json!({"action": "retry_connection"}),
                                &[("Origin", "http://outside.example".into())]).0, 403);
    assert_eq!(server.post("/api/startup", &json!({"action": "enable_manual_actions"})).0, 400);
    assert_eq!(server.post("/api/startup", &json!({"action": "invalid"})).0, 400);
    assert_eq!(server.post("/api/startup", &json!({"action": "set_focus_handover", "enabled": "true"})).0, 400);
    let (code, retry) = server.post("/api/startup", &json!({"action": "retry_connection"}));
    assert_eq!(code, 200);
    assert_eq!(retry["state"]["phase"], json!("connected"));
    assert!(!adapter.focus_enabled.load(Ordering::SeqCst));
    assert_eq!(server.post("/api/startup", &json!({"action": "set_focus_handover", "enabled": true})).0, 200);
    assert!(adapter.focus_enabled.load(Ordering::SeqCst));
    assert_eq!(server.post("/api/manual-actions", &json!({"action": "start", "routine": "scan_selected"})).0, 200);
    assert_eq!(adapter.owner.lock().unwrap().as_deref(), Some("scan_selected"));
    assert_eq!(server.post("/api/startup", &json!({"action": "stop_everything", "source": "panel"})).0, 200);
    assert_eq!((adapter.owner.lock().unwrap().clone(), adapter.stopped_by.lock().unwrap().clone()),
               (None, Some("stop everything (panel)".to_string())));
    assert_eq!(server.post("/api/manual-actions", &json!({"action": "start", "routine": "scan_selected"})).0, 200);
}

#[test]
fn advanced_attached_session_starts_without_launcher_adapter() {
    struct Pinned {
        starts: AtomicUsize,
    }
    impl ObservationAdapter for Pinned {}
    impl ActionAdapter for Pinned {
        fn actions_snapshot(&self) -> Py<Value> {
            Ok(json!({"actual_mode": "manual", "ownership": {"owner": null, "state": "idle"},
                      "routines": {"scan_selected": {"available": true, "ready": true, "active": false}}}))
        }
        fn start_action(&self, _name: &str, _request: Value) -> Py<Value> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"accepted": true, "reason": "started"}))
        }
        fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
            Ok(json!({"accepted": false, "reason": "no_owner"}))
        }
        fn has_stop_everything(&self) -> bool {
            true
        }
        fn stop_everything(&self, _source: &str) -> Option<Py<Value>> {
            Some(Ok(json!({"accepted": true, "reason": "already_idle"})))
        }
    }
    let scratch = Scratch::new();
    let actions = Arc::new(Pinned { starts: AtomicUsize::new(0) });
    let server = serve(&scratch.0, Adapters { action_adapter: Some(actions.clone()), ..Adapters::default() });
    assert_eq!(server.get("/api/startup").json()["phase"], json!("connected"));
    assert_eq!(server.post("/api/manual-actions", &json!({"action": "start", "routine": "scan_selected"})).0, 200);
    assert_eq!(server.post("/api/startup", &json!({"action": "retry_connection"})).1["reason"], json!("pinned_session_retry_unavailable"));
    assert_eq!(server.post("/api/startup", &json!({"action": "stop_everything"})).1["reason"], json!("already_idle"));
    assert_eq!(actions.starts.load(Ordering::SeqCst), 1);
}

// ------------------------------------------------------------ observer.html, rendered by node

const ENTRY: &str = "  refreshLive();\n  refreshGameState();\n  setInterval(renderLive,250);\n})();";

/// The page's inline script with its start-up replaced, run in `harness` by node.
fn render(entry: &str, harness: &str) -> Value {
    let html = std::fs::read_to_string(html_path()).unwrap();
    let start = html.find("<script>").unwrap() + "<script>".len();
    let script = &html[start..start + html[start..].find("</script>").unwrap()];
    assert!(script.contains(ENTRY), "observer.html start-up changed");
    let script = script.replace(ENTRY, entry);
    let code = harness.replace("SCRIPT", &pyjson::dumps(&json!(script), pyjson::DEFAULT).unwrap());
    let scratch = Scratch::new();
    let path = scratch.0.join("cockpit-render.js");
    std::fs::write(&path, code).unwrap();
    let output = std::process::Command::new("node").arg(&path).output().expect("node on PATH");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn cockpit_live_authority_fresh_fields_bound_assessment_and_recorded_history() {
    let rendered = render("  globalThis.setCockpit=(s,m,a)=>{startup=s;mode=m;actions=a;}; globalThis.cockpit={renderLive,captureAssessment,actionRequest,renderHistory,selectAction};\n})();", r#"
const elements = {};
globalThis.document = {getElementById(id) { return elements[id] ||= {
  textContent:'', hidden:false, checked:false, disabled:false, className:'', dataset:{}, style:{},
  attributes:{}, addEventListener(){}, scrollIntoView(){}, removeAttribute(name){delete this.attributes[name]},
  setAttribute(name,value){this.attributes[name]=String(value)}
}; }};
eval(SCRIPT);
const field=(value,t=1)=>({value,valid:true,fresh:true,observed_at:t});
const current={healthy:true,age_seconds:.4,acquired_at:1,sequence:1,fields:{
  target_identity:field('asteroid:4500'),distance:field(800),speed:field(0),
  hull_current:field(5005),hull_max:field(5005),target_current_hp:field(4500),target_max_hp:field(4500)}};
const startup={phase:'connected',instance_id:'launcher-A',game:{connection_id:'game-A',client_size:[2560,1440],observation_healthy:true},
  focus_handover:{available:true,enabled:false}};
const mode={actual_mode:'manual',pending:false};
const actions={actual_mode:'manual',server_monotonic:100,current_observation:current,
  ownership:{owner:null,state:'idle'},assessment_context:{token:'first',context_key:'same-target',expires_at:115,
    observation_sequence:1,wheel_point:[1280,400],flight_point_description:'upper-center flight view'},
  routines:{approach_current_target:{available:true,ready:true},scan_selected:{available:true,ready:true},
    auto_scan_selected:{available:true,ready:true,active:false}}};
setCockpit(startup,mode,actions); cockpit.renderLive();
cockpit.selectAction('approach_current_target');
const normal={range:elements.range.textContent,speed:elements.speed.textContent,mode:elements.actualmode.textContent,
  owner:elements.inputowner.textContent,marker:elements.targetmarker.style.left,band:elements.workband.style.width,
  startDisabled:elements.startbutton.disabled,pointHidden:elements.flightdiagram.hidden};
for(const id of ['clearcorridor','alignedheading','safestopped','flightpoint']) {elements[id].checked=true; cockpit.captureAssessment('approach_current_target')}
const assessed=!elements.startbutton.disabled;
actions.assessment_context={...actions.assessment_context,token:'renewed',expires_at:130,observation_sequence:2};
actions.server_monotonic=105; cockpit.renderLive();
const original=cockpit.actionRequest('approach_current_target','start').assessment_token;
actions.server_monotonic=116; cockpit.renderLive();
const expired={disabled:elements.startbutton.disabled,checked:elements.clearcorridor.checked};
actions.current_observation={...current,age_seconds:3,fields:{...current.fields,speed:field(5)}};
cockpit.renderLive();
const stale={speed:elements.speed.textContent,range:elements.range.textContent};
actions.current_observation={...current,fields:{...current.fields,distance:field(3400),target_current_hp:{valid:false,fresh:false,reason:'unreadable'}}};
cockpit.renderLive();
const offscale={marker:elements.targetmarker.textContent,flag:elements.offscale.hidden,hp:elements.hpvalue.textContent};
actions.current_observation={...current,fields:{...current.fields,distance:field(-2)}};cockpit.renderLive();
const invalidRange={range:elements.range.textContent,markerHidden:elements.targetmarker.hidden,
  issues:elements.issuebutton.textContent,reason:elements.diagfields.textContent};
actions.ownership={owner:'approach_current_target',state:'active',input_scope:'navigation'};
cockpit.renderLive();
const runningOwner={owner:elements.inputowner.textContent,cancelDisabled:elements.cancelbutton.disabled,startDisabled:elements.startbutton.disabled};
const recorded={run:'sample',manifest:{synthetic:true},lifecycle:'FINALIZED',status:{execution:{phase:'canceled'},
  result:{state:'canceled'},frames:{accepted:64,written:64,budget_skipped:7,dropped:0,unwritten:0,error:null},
  trace:{dropped:0,unwritten:0,error:null},status_write_errors:0},report:{complete_diagnostics:false}};
cockpit.renderHistory(recorded);
const history={state:elements.historicstate.textContent,coverage:elements.historiccoverage.textContent,
  synthetic:elements.historicsynthetic.hidden,liveRange:elements.range.textContent};
startup.game={...startup.game,client_size:[1920,1080],startup_layout:{mode:'auto_calibration',control_supported:false}};
actions.ownership={owner:null,state:'idle'};cockpit.renderLive();
const scaled={cause:elements.connectioncause.textContent,dimensions:elements.startupdetail.textContent};
startup.game.startup_layout.calibration={status:'registered'};cockpit.renderLive();
const registered={cause:elements.connectioncause.textContent};
startup.game.startup_layout.calibration={status:'pending',reason:'selected_panel_anchor_missing_or_ambiguous'};cockpit.renderLive();
const pending={cause:elements.connectioncause.textContent};
console.log(JSON.stringify({normal,assessed,original,expired,stale,offscale,invalidRange,runningOwner,history,scaled,registered,pending}));
"#);
    let normal = &rendered["normal"];
    assert_eq!((normal["range"].as_str(), normal["speed"].as_str()), (Some("800 m"), Some("0 m/s")));
    assert_eq!((normal["mode"].as_str(), normal["owner"].as_str()), (Some("Assist"), Some("Human")));
    let percent = |v: &Value| v.as_str().unwrap().trim_end_matches('%').parse::<f64>().unwrap();
    assert!((percent(&normal["marker"]) - 800. / 3000. * 100.).abs() < 1e-7);
    assert!((percent(&normal["band"]) - 800. / 3000. * 100.).abs() < 1e-7);
    assert_eq!((normal["startDisabled"].clone(), normal["pointHidden"].clone()), (json!(true), json!(false)));
    assert_eq!(rendered["assessed"], json!(true));
    assert_eq!(rendered["original"], json!("first"));
    assert_eq!(rendered["expired"], json!({"disabled": true, "checked": false}));
    assert_eq!(rendered["stale"], json!({"speed": "UNKNOWN", "range": "UNKNOWN"}));
    assert_eq!(rendered["offscale"]["marker"], json!("\u{203a}"));
    assert_eq!(rendered["offscale"]["flag"], json!(false));
    assert!(rendered["offscale"]["hp"].as_str().unwrap().ends_with("/ 4,500"));
    assert_eq!(rendered["invalidRange"]["range"], json!("UNKNOWN"));
    assert_eq!(rendered["invalidRange"]["markerHidden"], json!(true));
    assert!(rendered["invalidRange"]["issues"].as_str().unwrap().contains("1 field issue"));
    assert!(rendered["invalidRange"]["reason"].as_str().unwrap().contains("invalid numeric value"));
    assert_eq!(rendered["runningOwner"]["cancelDisabled"], json!(false));
    assert_eq!(rendered["runningOwner"]["startDisabled"], json!(true));
    assert!(rendered["runningOwner"]["owner"].as_str().unwrap().contains("Approach"));
    assert!(rendered["history"]["state"].as_str().unwrap().contains("canceled"));
    assert!(rendered["history"]["coverage"].as_str().unwrap().contains("budget-skipped 7"));
    assert!(rendered["history"]["coverage"].as_str().unwrap().contains("trace dropped 0"));
    assert_eq!(rendered["history"]["synthetic"], json!(false));
    assert_eq!(rendered["history"]["liveRange"], json!("UNKNOWN"));
    assert_eq!(rendered["scaled"]["cause"], json!("Calibrating HUD"));
    assert_eq!(rendered["registered"]["cause"], json!("Calibrated observation only"));
    assert_eq!(rendered["pending"]["cause"], json!("Select an asteroid for HUD calibration"));
    assert!(rendered["scaled"]["dimensions"].as_str().unwrap().contains("1920 \u{d7} 1080"));
}

#[test]
fn active_owner_can_request_stop_everything_when_live_gets_fail() {
    let rendered = render("  globalThis.cockpit={refreshLive,requestAction,requestStartup};\n})();", r#"
const elements={};let failGets=false;const posts=[];
globalThis.document={getElementById(id){return elements[id] ||= {
  textContent:'',hidden:false,checked:false,disabled:false,className:'',dataset:{},style:{},
  addEventListener(){},scrollIntoView(){},removeAttribute(){},setAttribute(){}};}};
globalThis.setTimeout=()=>{};
const field=value=>({value,valid:true,fresh:true,observed_at:1});
const startup={phase:'connected',instance_id:'live-one',game:{connection_id:'game-one'}};
const actions={actual_mode:'manual',server_monotonic:100,
  ownership:{owner:'approach_current_target',state:'active',input_scope:'navigation'},
  current_observation:{healthy:true,age_seconds:.3,acquired_at:1,sequence:1,fields:{distance:field(900),speed:field(5)}},
  routines:{approach_current_target:{active:true,phase:'cruising'}}};
globalThis.fetch=async (url,options={})=>{
  if(options.method==='POST'){posts.push({url,body:JSON.parse(options.body)});return {ok:true,json:async()=>({accepted:true,reason:'cancel_requested'})};}
  if(failGets)throw Error('synthetic GET failure');
  return {ok:true,json:async()=>url==='/api/startup'?startup:url==='/api/manual-actions'?actions:{actual_mode:'manual'}};
};
eval(SCRIPT);
(async()=>{
  await cockpit.refreshLive();failGets=true;await cockpit.refreshLive();
  const unavailable={range:elements.range.textContent,owner:elements.inputowner.textContent,
    cancelDisabled:elements.cancelbutton.disabled,stopDisabled:elements.globalstop.disabled,
    startDisabled:elements.startbutton.disabled,
    instruction:elements.instruction.textContent};
  await cockpit.requestStartup('stop_everything',{source:'panel'});
  console.log(JSON.stringify({unavailable,posts}));
})().catch(error=>{console.error(error);process.exitCode=1});
"#);
    let unavailable = &rendered["unavailable"];
    assert_eq!(unavailable["range"], json!("UNKNOWN"));
    assert_eq!(unavailable["owner"], json!("UNKNOWN"));
    assert_eq!(unavailable["cancelDisabled"], json!(true));
    assert_eq!(unavailable["stopDisabled"], json!(false));
    assert_eq!(unavailable["startDisabled"], json!(true));
    assert!(unavailable["instruction"].as_str().unwrap().contains("Routine state unknown"));
    let posts: Vec<(Value, Value)> = rendered["posts"].as_array().unwrap().iter()
        .map(|row| (row["url"].clone(), row["body"]["action"].clone())).collect();
    assert_eq!(posts, vec![(json!("/api/startup"), json!("stop_everything"))]);
}

#[test]
fn a_panel_routine_owning_input_renders_and_stop_everything_stays_available() {
    // Live 2026-11-29: with Auto-mine running, every render threw on checks['auto_mine'].
    let rendered = render("  globalThis.setCockpit=(s,m,a)=>{startup=s;mode=m;actions=a;}; globalThis.cockpit={renderLive};\n})();", r#"
const elements={};
globalThis.document={getElementById(id){return elements[id] ||= {
  textContent:'',hidden:false,checked:false,disabled:false,className:'',dataset:{},style:{},attributes:{},
  addEventListener(){},scrollIntoView(){},removeAttribute(){},setAttribute(k,v){this.attributes[k]=String(v)}};}};
eval(SCRIPT);
const startup={phase:'connected',instance_id:'i',game:{connection_id:'g'}};
const routines={scan_selected:{available:true,ready:true},auto_mine:{active:true,state:'active'}};
setCockpit(startup,{actual_mode:'manual',pending:false},{actual_mode:'manual',server_monotonic:100,
  ownership:{owner:'auto_mine',state:'active',input_scope:'selection_navigation_and_weapons'},routines});
cockpit.renderLive();
const running={state:elements.operationstate.textContent,owner:elements.inputowner.textContent,stop:elements.globalstop.disabled};
setCockpit(startup,{actual_mode:'manual',pending:false},{actual_mode:'manual',server_monotonic:101,
  ownership:{owner:null,state:'idle'},routines:{...routines,auto_mine:{active:false,state:'canceled'}}});
cockpit.renderLive();
console.log(JSON.stringify({running,after:elements.startbutton.textContent}));
"#);
    assert_eq!(rendered["running"], json!({"state": "Routine active", "owner": "auto_mine \u{b7} active", "stop": false}));
    assert_eq!(rendered["after"], json!("Start visible scan"));
}

#[test]
fn stalled_poll_ages_image_and_original_assessment_without_renewal() {
    let rendered = render("  globalThis.cockpit={refreshLive,captureAssessment}; setInterval(renderLive,250);\n})();", r#"
const elements={};let clock=0,stuck=false,watchdog=null;const timers=[];
globalThis.performance={now:()=>clock};
globalThis.setInterval=callback=>{watchdog=callback};
globalThis.setTimeout=(callback,ms)=>{const timer={callback,ms,cleared:false};timers.push(timer);return timer};
globalThis.clearTimeout=timer=>{if(timer)timer.cleared=true};
globalThis.document={getElementById(id){return elements[id] ||= {
  textContent:'',hidden:false,checked:false,disabled:false,className:'',dataset:{},style:{},
  addEventListener(){},scrollIntoView(){},removeAttribute(){},setAttribute(){}};}};
const field=value=>({value,valid:true,fresh:true,observed_at:1});
const startup={phase:'connected',instance_id:'i',game:{connection_id:'g'}};
const actions={actual_mode:'manual',server_monotonic:100,ownership:{owner:null,state:'idle'},
  current_observation:{healthy:true,age_seconds:.1,acquired_at:1,sequence:1,fields:{distance:field(700),speed:field(0)}},
  assessment_context:{token:'original',context_key:'target',expires_at:115,observation_sequence:1},
  routines:{scan_selected:{available:true,ready:true},approach_current_target:{available:true,ready:true}}};
globalThis.fetch=async url=>{
  if(stuck)return new Promise(()=>{});
  return {ok:true,json:async()=>url==='/api/startup'?startup:url==='/api/manual-actions'?actions:{actual_mode:'manual'}};
};
eval(SCRIPT);
(async()=>{
  await cockpit.refreshLive();
  elements.scanselectedsafe.checked=true;cockpit.captureAssessment('scan_selected');
  const first=elements.range.textContent;
  clock=2100;watchdog();const stale={range:elements.range.textContent,age:elements.imageage.textContent};
  clock=16000;watchdog();const expired=elements.scanselectedsafe.checked;
  stuck=true;const pending=cockpit.refreshLive();
  clock=19000;for(const timer of timers.filter(row=>!row.cleared&&row.ms===3000))timer.callback();
  await pending;
  console.log(JSON.stringify({first,stale,expired,afterTimeout:elements.range.textContent,
    stopDisabled:elements.globalstop.disabled}));
})().catch(error=>{console.error(error);process.exitCode=1});
"#);
    assert_eq!(rendered["first"], json!("700 m"));
    assert_eq!(rendered["stale"]["range"], json!("UNKNOWN"));
    assert!(rendered["stale"]["age"].as_str().unwrap().contains("STALE"));
    assert_eq!(rendered["expired"], json!(false));
    assert_eq!(rendered["afterTimeout"], json!("UNKNOWN"));
    assert_eq!(rendered["stopDisabled"], json!(false));
}

// ------------------------------------------------------------ test_side_panel.RouteTests

struct StillFollower;

impl Follower for StillFollower {
    fn last(&self) -> Value {
        json!({"mode": "beside_right"})
    }
    fn start(&self) {}
    fn stop(&self, _timeout: f64) {}
}

/// `Mock()` launcher: only the methods the test configures answer.
#[derive(Default)]
struct MockLauncher {
    stop_calls: Mutex<Vec<String>>,
}

impl ObservationAdapter for MockLauncher {}

impl ActionAdapter for MockLauncher {
    fn actions_snapshot(&self) -> Py<Value> {
        Err(Exception::new("TypeError", "Mock is not a dict"))
    }
    fn start_action(&self, _name: &str, _request: Value) -> Py<Value> {
        Err(Exception::new("TypeError", "Mock is not a dict"))
    }
    fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
        Err(Exception::new("TypeError", "Mock is not a dict"))
    }
    fn has_stop_everything(&self) -> bool {
        true
    }
    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        self.stop_calls.lock().unwrap().push(source.into());
        Some(Ok(json!({"accepted": true, "reason": "stopping"})))
    }
}

impl StartupAdapter for MockLauncher {
    fn startup_snapshot(&self) -> Py<Value> {
        Err(Exception::new("ValueError", "invalid_startup_snapshot"))
    }
    fn retry_connection(&self) -> Py<Value> {
        Err(Exception::new("TypeError", "Mock is not a dict"))
    }
    fn set_focus_handover(&self, _enabled: &Value) -> Py<Value> {
        Err(Exception::new("TypeError", "Mock is not a dict"))
    }
    fn today_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(json!({"day": "2026-11-29", "npc": {"kills": 9}})))
    }
}

#[test]
fn dock_page_and_state_are_served_and_f8_stops_everything() {
    let scratch = Scratch::new();
    let panel = Arc::new(SidePanel::new(Some(Arc::new(HotkeyEvents::default())), Some(Arc::new(StillFollower)),
        Box::new(|_, _| panic!("no hotkeys in this test")), Box::new(|_| None), Box::new(|_| {})));
    let launcher = Arc::new(MockLauncher::default());
    let server = make_server(&scratch.0, 0, Adapters { action_adapter: Some(launcher.clone()), startup_adapter: Some(launcher.clone()),
                                                       dock_adapter: Some(panel.clone()), ..Adapters::default() }).unwrap();
    let observer = server.observer.clone();
    let server = Running::start(server);
    assert_eq!(server.get("/dock").body, std::fs::read(dock_html_path()).unwrap());
    let state = server.get("/api/dock").json();
    assert_eq!(state["hotkeys"]["sequence"], json!(0));
    assert_eq!(state["window"]["mode"], json!("beside_right"));
    panel.events.record("F9", None);
    let claim = |body: Value| server.post("/api/dock", &body).1;
    assert_eq!(claim(json!({"action": "claim_hotkey", "sequence": 1}))["accepted"], json!(true));
    assert_eq!(claim(json!({"action": "claim_hotkey", "sequence": 1}))["accepted"], json!(false));
    assert_eq!(claim(json!({"action": "claim_hotkey", "sequence": "1"})), json!({"error": "invalid_dock_request"}));
    assert_eq!(server.get("/api/today").json(), json!({"day": "2026-11-29", "npc": {"kills": 9}}));
    assert_eq!(observer.hotkey_stop_everything().unwrap()["accepted"], json!(true));
    assert_eq!(*launcher.stop_calls.lock().unwrap(), vec!["stop everything (F8)".to_string()]);
}

#[test]
fn panel_title_matches_the_window_finder() {
    let page = std::fs::read_to_string(dock_html_path()).unwrap();
    assert!(page.contains(&format!("<title>{}</title>", bsgo::dock_window::PANEL_TITLE)));
}

// ------------------------------------------------------------ test_cockpit_contract (HTTP)

/// The event log is process-wide: one Manual controller at a time.
static SERIAL: Mutex<()> = Mutex::new(());

const PROFILE: &str = "largehud-20261003";

/// support.snapshot
fn snapshot(sequence: u64, at: f64, distance: i64) -> Snapshot {
    let values = [("speed", json!(0)), ("distance", json!(distance)), ("asteroid_selected", json!(true)),
        ("target_identity", json!("asteroid:hp:3900")), ("target_portrait", json!(vec![3; 144])), ("target_max_hp", json!(3900)),
        ("hull_current", json!(5005)), ("hull_max", json!(5005)), ("view_revision", json!(1)), ("selection_track_id", json!(1))];
    let fields: IndexMap<String, FieldValue> = values.into_iter().map(|(k, v)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
    let mut row = Snapshot::new(sequence, 1, sequence, at, at, PROFILE, (4, 3), fields);
    row.window_id = "42:17".into();
    row
}

struct CockpitRunner {
    calls: Arc<Mutex<Vec<String>>>,
    entered: Arc<Event>,
    release: Arc<Event>,
}

impl Runner for CockpitRunner {
    fn run(&self, name: &str, args: RunArgs) -> Result<Value, Exception> {
        self.calls.lock().unwrap().push(name.into());
        let backend = bsgo::input::RecordingInputBackend::new(bsgo::input::BackendOptions::default()).unwrap();
        let (down, _) = backend.press_key("Z", &bsgo::input::Context::default()).unwrap();
        (args.on_delivery)(&down, "injected");
        self.entered.set();
        self.release.wait(Some(3.0));
        Ok(json!({"state": "blocked", "reason": "fixture_finished", "final_stop_observed": true,
                  "shutdown": {"input_idle": true, "dispatcher": true, "recognition": true, "source": true},
                  "cancel_requested": true}))
    }
}

/// test_cockpit_contract.CockpitFixture: the real Manual controller behind the server.
struct Cockpit {
    _serial: MutexGuard<'static, ()>,
    scratch: Scratch,
    now: Arc<Mutex<f64>>,
    row: Arc<Mutex<Snapshot>>,
    calls: Arc<Mutex<Vec<String>>>,
    entered: Arc<Event>,
    release: Arc<Event>,
    controller: Arc<ManualAssistController>,
    server: Running,
}

impl Cockpit {
    fn new() -> Cockpit {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let scratch = Scratch::new();
        let now = Arc::new(Mutex::new(bsgo::clock::monotonic()));
        let row = Arc::new(Mutex::new(snapshot(1, *now.lock().unwrap(), 1000)));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let provided = row.clone();
        let mut options = Options::new(Arc::new(move || Ok(Some(Arc::new(provided.lock().unwrap().clone())))));
        let clock = now.clone();
        options.clock = Arc::new(move || *clock.lock().unwrap());
        options.runner = Some(Arc::new(CockpitRunner { calls: calls.clone(), entered: entered.clone(), release: release.clone() }));
        options.wheel_point = Some(json!([2, 1]));
        let seen = calls.clone();
        options.focus_handover_capability = Some(Arc::new(move |_cause: &str| {
            seen.lock().unwrap().push("focus".into());
            Ok(Value::Null)
        }));
        let controller = ManualAssistController::new(scratch.0.join("session"), options).unwrap();
        let server = serve(&scratch.0, Adapters { action_adapter: Some(Arc::new(controller.clone())), ..Adapters::default() });
        Cockpit { _serial: serial, scratch, now, row, calls, entered, release, controller, server }
    }

    fn state(&self) -> Value {
        let reply = self.server.get("/api/manual-actions");
        assert_eq!(reply.status, 200);
        reply.json()
    }

    fn request(&self) -> Value {
        json!({"assessment_token": self.state()["assessment_context"]["token"],
               "supervisor_assessment": {"clear_corridor": true, "aligned_heading": true, "safe_stopped_scene": true,
                                         "flight_point": true}})
    }

    fn start(&self, request: &Value) -> (u16, Value) {
        self.server.post("/api/manual-actions", &json!({"action": "start", "routine": "approach_current_target", "request": request}))
    }

    fn fresh(&self) {
        self.fresh_at(1000);
    }

    fn fresh_at(&self, distance: i64) {
        let mut now = self.now.lock().unwrap();
        *now += 1.0;
        let sequence = self.row.lock().unwrap().sequence + 1;
        *self.row.lock().unwrap() = snapshot(sequence, *now, distance);
    }

    /// `replace(row, fields={**row.fields, name: field})`
    fn set_field(&self, name: &str, field: FieldValue) {
        self.row.lock().unwrap().fields.insert(name.into(), field);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for Cockpit {
    fn drop(&mut self) {
        self.release.set();
        self.controller.close(2.0, None);
    }
}

#[test]
fn cockpit_reading_or_history_selection_never_dispatch() {
    let cockpit = Cockpit::new();
    package(&cockpit.scratch.0, "historical", true, true, "capturing");
    cockpit.server.get("/api/status?run=historical");
    let state = cockpit.state();
    assert_eq!(state["current_observation"]["distance"], json!(1000));
    assert_eq!(state["app_control_enabled"], json!(false));
    assert_eq!(state["actual_mode"], json!("manual"));
    assert!(state["ownership"]["owner"].is_null());
    assert!(cockpit.calls().is_empty());
}

#[test]
fn cockpit_current_hp_unknown_does_not_discard_known_maximum() {
    let cockpit = Cockpit::new();
    let at = cockpit.row.lock().unwrap().acquired_at;
    cockpit.set_field("target_current_hp", FieldValue::invalid(at, Some("synthetic_incomplete_glyph")).unwrap());
    let fields = cockpit.state()["current_observation"]["fields"].clone();
    assert!(fields["target_current_hp"]["value"].is_null());
    assert_eq!(fields["target_current_hp"]["valid"], json!(false));
    assert_eq!(fields["target_current_hp"]["reason"], json!("synthetic_incomplete_glyph"));
    assert_eq!(fields["target_max_hp"]["valid"], json!(true));
    assert_eq!(fields["target_max_hp"]["value"], json!(3900));
    assert!(!cockpit.state()["assessment_context"].is_null());
}

#[test]
fn cockpit_new_invalid_fields_replace_prior_values_and_stale_context_cannot_arm() {
    let cockpit = Cockpit::new();
    assert_eq!(cockpit.state()["current_observation"]["speed"], json!(0));
    cockpit.fresh();
    let now = *cockpit.now.lock().unwrap();
    cockpit.set_field("speed", FieldValue::invalid(now, Some("synthetic_occlusion")).unwrap());
    let state = cockpit.state();
    assert!(state["current_observation"]["speed"].is_null());
    assert!(state["assessment_context"].is_null());
    cockpit.fresh();
    *cockpit.now.lock().unwrap() += 3.0;
    let state = cockpit.state();
    assert_eq!(state["current_observation"]["fields"]["speed"]["fresh"], json!(false));
    assert!(state["assessment_context"].is_null());
    assert_eq!(state["routines"]["approach_current_target"]["ready"], json!(false));
}

#[test]
fn cockpit_distance_is_actual_unclamped_measurement_and_negative_cannot_arm() {
    let cockpit = Cockpit::new();
    cockpit.fresh_at(4500);
    let state = cockpit.state();
    assert_eq!(state["current_observation"]["distance"], json!(4500));
    assert_eq!(state["routines"]["scan_selected"]["ready"], json!(false));
    cockpit.fresh_at(-1);
    let state = cockpit.state();
    assert_eq!(state["current_observation"]["distance"], json!(-1));
    assert!(state["assessment_context"].is_null());
}

#[test]
fn cockpit_original_checked_token_expires_even_after_fresh_polling() {
    let cockpit = Cockpit::new();
    let request = cockpit.request();
    let original = cockpit.state()["assessment_context"].clone();
    for _ in 0..16 {
        cockpit.fresh();
        cockpit.state();
    }
    let latest = cockpit.state()["assessment_context"].clone();
    assert_eq!(original["context_key"], latest["context_key"]);
    assert!(latest["expires_at"].as_f64().unwrap() > original["expires_at"].as_f64().unwrap());
    let (code, result) = cockpit.start(&request);
    assert_eq!(code, 409);
    assert_eq!(result["reason"], json!("fresh_target_assessment_token_required"));
    assert!(cockpit.calls().is_empty());
}

#[test]
fn cockpit_four_assessments_required_and_cancel_remains_reachable_after_stop_everything() {
    let cockpit = Cockpit::new();
    let request = cockpit.request();
    for key in ["clear_corridor", "aligned_heading", "safe_stopped_scene", "flight_point"] {
        let mut rejected = request.clone();
        rejected["supervisor_assessment"][key] = json!(false);
        assert_eq!(cockpit.start(&rejected).0, 409, "{key}");
    }
    assert!(cockpit.calls().is_empty());
    assert_eq!(cockpit.start(&request).0, 200);
    assert!(cockpit.entered.wait(Some(1.0)));
    let state = cockpit.state();
    assert_eq!(state["ownership"]["owner"], json!("approach_current_target"));
    assert_eq!(state["app_control_enabled"], json!(true));
    assert_eq!(state["decisions_enabled"], json!(false));
    assert_eq!(cockpit.server.post("/api/startup", &json!({"action": "stop_everything"})).0, 200);
    assert_eq!(cockpit.server.post("/api/manual-actions", &json!({"action": "stop", "routine": "approach_current_target"})).0, 200);
    assert!(!cockpit.calls().contains(&"focus".to_string()));
}

#[test]
fn cockpit_disabled_capabilities_and_mutation_origin_guards() {
    let cockpit = Cockpit::new();
    assert_eq!(cockpit.state()["routines"]["scan_nearby_unscanned"]["available"], json!(false));
    let (code, result) = cockpit.server.post("/api/control-mode", &json!({"mode": "autopilot"}));
    assert_eq!(code, 409);
    assert_eq!(result["state"]["actual_mode"], json!("manual"));
    assert_eq!(result["state"]["requested_mode"], json!("autopilot"));
    for header in [("Origin", "http://other.invalid"), ("Host", "other.invalid"), ("Sec-Fetch-Site", "cross-site")] {
        let reply = cockpit.server.post_with("/api/startup", &json!({"action": "stop_everything"}), &[(header.0, header.1.into())]);
        assert_eq!(reply.0, 403, "{header:?}");
    }
    assert!(cockpit.calls().is_empty());
}

#[test]
fn cockpit_mode_mutation_serializes_with_stop_everything() {
    struct SlowMode {
        entered: Arc<Event>,
        release: Arc<Event>,
    }
    impl ModeController for SlowMode {
        fn snapshot(&self) -> Py<Value> {
            Ok(json!({"actual_mode": "manual", "pending": false}))
        }
        fn request(&self, _mode: &str) -> Py<Value> {
            self.entered.set();
            self.release.wait(Some(2.0));
            Ok(json!({"accepted": true}))
        }
    }
    /// The controller, with a signal when Stop everything reaches it.
    struct Watched {
        controller: Arc<ManualAssistController>,
        stopped: Arc<Event>,
    }
    impl ObservationAdapter for Watched {}
    impl ActionAdapter for Watched {
        fn actions_snapshot(&self) -> Py<Value> {
            self.controller.actions_snapshot()
        }
        fn start_action(&self, name: &str, request: Value) -> Py<Value> {
            ActionAdapter::start_action(&self.controller, name, request)
        }
        fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value> {
            ActionAdapter::stop_action(&self.controller, name, source)
        }
        fn has_stop_everything(&self) -> bool {
            true
        }
        fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
            self.stopped.set();
            ActionAdapter::stop_everything(&self.controller, source)
        }
    }
    let cockpit = Cockpit::new();
    let (entered, release, stopped, stop_sent) = (Arc::new(Event::new()), Arc::new(Event::new()), Arc::new(Event::new()),
                                                  Arc::new(Event::new()));
    let server = Arc::new(serve(&cockpit.scratch.0, Adapters {
        action_adapter: Some(Arc::new(Watched { controller: cockpit.controller.clone(), stopped: stopped.clone() })),
        mode_controller: Some(Arc::new(SlowMode { entered: entered.clone(), release: release.clone() })),
        ..Adapters::default() }));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let first = {
        let (server, replies) = (server.clone(), replies.clone());
        std::thread::spawn(move || replies.lock().unwrap().push(server.post("/api/control-mode", &json!({"mode": "manual"})).0))
    };
    assert!(entered.wait(Some(1.0)));
    let second = {
        let (server, replies, stop_sent) = (server.clone(), replies.clone(), stop_sent.clone());
        std::thread::spawn(move || {
            stop_sent.set();
            let code = server.post("/api/startup", &json!({"action": "stop_everything"})).0;
            replies.lock().unwrap().push(code);
        })
    };
    assert!(stop_sent.wait(Some(1.0)));
    assert!(!stopped.wait(Some(0.15)), "Stop everything raced an unacknowledged mode mutation");
    release.set();
    first.join().unwrap();
    second.join().unwrap();
    assert!(stopped.is_set());
    assert_eq!(*replies.lock().unwrap(), vec![200, 200]);
}

#[test]
fn page_paths_point_at_the_served_files() {
    assert!(html_path().is_file() && dock_html_path().is_file());
}

// ------------------------------------------------------------ the panel's Switch (/api/activity)

/// POST `body` to /api/activity, then the switch's state once it has ended, without the clock and
/// the sector list. With no game attached, /api/startup names no window, so the dashboard's own
/// Wingman client refuses before any input: the same rows a Python dashboard gives.
fn switch_until_done(server: &Running, body: Value) -> (Value, Value) {
    let (code, begun) = server.post("/api/activity", &body);
    assert_eq!(code, 200);
    for _ in 0..200 {
        let mut state = server.get("/api/activity").json();
        if state["running"] == json!(false) {
            let map = state.as_object_mut().unwrap();
            assert!(map.remove("sectors").unwrap().as_array().unwrap().iter().any(|s| s == "HATIR"));
            assert!(map.remove("started_at").unwrap().is_f64());
            return (begun, state);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the switch never ended");
}

const LABELS: &str = r#"{"hatir_mining": "Hatir asteroid farm", "calibaan_mining": "Calibaan asteroid farm",
    "exrun_mining": "Exrun asteroid farm", "exrun_drones": "Exrun drone farm",
    "bonamist_farm": "Bonamist farm", "spectris_farm": "Spectris farm", "gemino_farm": "Gemino farm",
    "hatir_npc_farm": "Hatir NPC farm"}"#;

#[test]
fn the_panel_switch_drives_the_dashboards_own_api_and_stops_without_a_game_window() {
    let scratch = Scratch::new();
    let server = serve(&scratch.0, Adapters::default());
    let labels: Value = serde_json::from_str(LABELS).unwrap();
    let (begun, state) = switch_until_done(&server, json!({"sector": "HATIR"}));
    assert_eq!(begun, json!({"accepted": true, "reason": "jumping"}));
    let steps = json!([{"travelled": "game_window_not_foreground", "hops": []}]);
    assert_eq!(state, json!({"activity": null, "sector": "HATIR", "running": false, "steps": steps,
        "outcome": {"accepted": false, "reason": "game_window_not_foreground", "steps": steps}, "activities": labels}));
    let (begun, state) = switch_until_done(&server, json!({"activity": "hatir_mining"}));
    assert_eq!(begun, json!({"accepted": true, "reason": "switching"}));
    let steps = json!([{"ship_change": "Hel", "accepted": false, "reason": "game_window_not_foreground"}]);
    assert_eq!(state, json!({"activity": "hatir_mining", "sector": null, "running": false, "steps": steps,
        "outcome": {"accepted": false, "reason": "game_window_not_foreground", "steps": steps}, "activities": labels}));
    assert_eq!(serde_json::to_string(&state["activities"]).unwrap(), serde_json::to_string(&labels).unwrap(), "the panel's order");
}

// ------------------------------------------------------------ test_observation_api (HTTP)

#[test]
fn observation_general_ship_http_read_sends_no_input() {
    let cockpit = Cockpit::new();
    let at = cockpit.row.lock().unwrap().acquired_at;
    cockpit.set_field("ship_telemetry", FieldValue::new(json!({"display_only": true, "speed": 25.7, "hull_current": 4684,
        "hull_max": 5005, "energy_current": 671, "energy_max": 800, "reasons": {}}), at).unwrap());
    cockpit.set_field("asteroid_selected", FieldValue { value: Value::Null, observed_at: at, valid: false, reason: Some("no_asteroid".into()) });
    let reply = cockpit.server.get("/api/observation");
    assert_eq!(reply.status, 200);
    let state = reply.json();
    assert_eq!(state["game_state"]["ship"]["speed"]["value"], json!(25.7));
    assert_eq!(state["game_state"]["ship"]["hull_current"]["display_only"], json!(true));
    assert_eq!(state["routines"]["approach_current_target"]["machine_ready"], json!(false));
    assert!(state["assessment_context"].is_null());
    assert!(cockpit.calls().is_empty());
}

#[test]
fn observation_get_schema_history_isolation_no_control_and_rejected_mutation() {
    let cockpit = Cockpit::new();
    package(&cockpit.scratch.0, "recorded", true, true, "capturing");
    let mut state = Value::Null;
    for _ in 0..3 {
        let reply = cockpit.server.get("/api/observation");
        assert_eq!(reply.status, 200);
        state = reply.json();
        assert_eq!(state["observation"]["fields"]["distance"]["value"], json!(1000));
        assert_eq!(state["state_machine"]["phase"], json!("idle"));
        assert_eq!(state["capabilities"]["read_only"], json!(true));
    }
    cockpit.server.get("/api/status?run=recorded");
    assert_eq!(cockpit.server.get("/api/observation").json()["observation"]["fields"]["distance"]["value"], json!(1000));
    assert!(cockpit.calls().is_empty());
    assert_eq!(cockpit.server.post("/api/observation", &json!({"action": "start"})).0, 404);
    assert_eq!(cockpit.server.get("/api/observation?run=recorded").status, 400);
    let reply = cockpit.server.get("/api/observation/schema");
    assert_eq!(reply.status, 200);
    let schema = reply.json();
    assert_eq!(&schema, bsgo::observation_api::observation_schema());
    for name in schema["required"].as_array().unwrap() {
        assert!(state.get(name.as_str().unwrap()).is_some(), "{name}");
    }
    assert_eq!(cockpit.server.get_with("/api/observation", &[("Host", "untrusted.invalid".into())]).status, 403);
    assert_eq!(cockpit.server.get_with("/api/observation", &[("Sec-Fetch-Site", "cross-site".into())]).status, 403);
}

#[test]
fn observation_unattached_never_uses_historical_observations() {
    let scratch = Scratch::new();
    package(&scratch.0, "recorded", false, true, "capturing");
    let server = serve(&scratch.0, Adapters::default());
    let reply = server.get("/api/observation");
    assert_eq!(reply.header("Cache-Control"), Some("no-store"));
    let state = reply.json();
    assert_eq!(state["status"], json!("unavailable"));
    assert_eq!(state["control"]["input_owner"], json!("unknown"));
    assert_eq!(state["observation"]["available"], json!(false));
    assert!(state["observation"]["issue_count"].is_null());
    assert!(state["observation"]["fields"].as_object().unwrap().values().all(|row| row["value"].is_null()));
}

#[test]
fn observation_provider_failure_returns_partial_503_and_read_does_not_lock_stop_everything() {
    struct Failing;
    impl ObservationAdapter for Failing {}
    impl ActionAdapter for Failing {
        fn actions_snapshot(&self) -> Py<Value> {
            Err(Exception::value("fixture failure"))
        }
        fn start_action(&self, _name: &str, _request: Value) -> Py<Value> {
            panic!("no start")
        }
        fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
            panic!("no stop")
        }
    }
    {
        let scratch = Scratch::new();
        let server = serve(&scratch.0, Adapters { action_adapter: Some(Arc::new(Failing)), ..Adapters::default() });
        let reply = server.get("/api/observation");
        assert_eq!(reply.status, 503);
        let state = reply.json();
        assert!(state["source_errors"].get("actions").is_some(), "{}", state["source_errors"]);
        assert!(state["observation"]["fields"]["speed"]["value"].is_null());
        assert_eq!(state["control"]["input_owner"], json!("unknown"));
    }
    struct Mode {
        entered: Arc<Event>,
        release: Arc<Event>,
    }
    impl ModeController for Mode {
        fn snapshot(&self) -> Py<Value> {
            self.entered.set();
            self.release.wait(Some(2.0));
            Ok(json!({"actual_mode": "manual"}))
        }
        fn request(&self, _mode: &str) -> Py<Value> {
            panic!("no mode change")
        }
    }
    struct Startup;
    impl StartupAdapter for Startup {
        fn startup_snapshot(&self) -> Py<Value> {
            Ok(json!({"phase": "connected"}))
        }
        fn retry_connection(&self) -> Py<Value> {
            panic!("no retry")
        }
        fn set_focus_handover(&self, _enabled: &Value) -> Py<Value> {
            panic!("no handover")
        }
    }
    struct Actions {
        done: Arc<Event>,
    }
    impl ObservationAdapter for Actions {}
    impl ActionAdapter for Actions {
        fn actions_snapshot(&self) -> Py<Value> {
            Ok(json!({"ownership": {"owner": null, "state": "idle"}, "routines": {}}))
        }
        fn start_action(&self, _name: &str, _request: Value) -> Py<Value> {
            panic!("no start")
        }
        fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
            panic!("no stop")
        }
        fn has_stop_everything(&self) -> bool {
            true
        }
        fn stop_everything(&self, _source: &str) -> Option<Py<Value>> {
            self.done.set();
            Some(Ok(json!({"accepted": true})))
        }
    }
    let scratch = Scratch::new();
    let (entered, release, done) = (Arc::new(Event::new()), Arc::new(Event::new()), Arc::new(Event::new()));
    let server = Arc::new(serve(&scratch.0, Adapters {
        startup_adapter: Some(Arc::new(Startup)), action_adapter: Some(Arc::new(Actions { done: done.clone() })),
        mode_controller: Some(Arc::new(Mode { entered: entered.clone(), release: release.clone() })), ..Adapters::default() }));
    let reader = {
        let server = server.clone();
        std::thread::spawn(move || server.get("/api/observation").status)
    };
    assert!(entered.wait(Some(1.0)));
    let (code, reply) = server.post("/api/startup", &json!({"action": "stop_everything"}));
    assert_eq!((code, &reply["accepted"]), (200, &json!(true)));
    assert!(done.is_set());
    release.set();
    reader.join().unwrap();
}
