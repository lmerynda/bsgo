//! The Wingman CLI client: its requests to a dashboard (a test-local HTTP server standing in for
//! observer_ui, which is not ported yet) and its event-log lines (pinned to a Python run).

use bsgo::wingman::{Start, Wingman, dashboard_url, log};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A dashboard answering each path with `reply(method, path)`; records every request.
fn dashboard(reply: fn(&str, &str) -> Value) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut parts = first.split_whitespace();
            let (method, path) = (parts.next().unwrap().to_string(), parts.next().unwrap().to_string());
            let body = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
            record.lock().unwrap().push((method.clone(), path.clone(), body));
            let text = reply(&method, &path).to_string();
            let status = if path == "/missing" { "404 Not Found" } else { "200 OK" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}", text.len());
        }
    });
    (base, seen)
}

fn client(base: String, focused: bool) -> Wingman {
    Wingman { base, focuser: Some(Box::new(move || focused)) }
}

fn actions(_: &str, path: &str) -> Value {
    match path {
        "/api/manual-actions" => json!({"accepted": true, "reason": "arming", "state": {"big": 1}, "ownership": {"owner": "auto_mine"},
            "server_monotonic": 100.0, "assessment_context": {"token": "t1", "expires_at": 101.0},
            "visible_assessment_context": {"token": "v1", "expires_at": 99.0},
            "routines": {"auto_mine": {"active": true, "state": "active", "reason": null, "extra": 1}},
            "current_observation": {"fields": {"speed": {"value": 12, "valid": true}, "distance": {"value": 0, "valid": false, "reason": "no_target"},
                                               "other": {"value": 1, "valid": true}}},
            "mining_resources": ["Water"], "auto_repair": {"enabled": true}, "ammo_restock": {"enabled": false}}),
        "/api/startup" => json!({"phase": "attached", "reason": "ok", "game": {"pid": 7, "hwnd": 0, "client_size": [3840, 2160]},
                                 "runs_root": "nowhere"}),
        _ => json!({"accepted": true, "path": path}),
    }
}

#[test]
fn a_farm_preset_starts_spectris_farm_with_its_targets_prey_and_hp_limit() {
    let (base, seen) = dashboard(actions);
    let wingman = client(base, true);
    wingman.start("bonamist_farm", &Start::default()).unwrap();
    wingman.start("gemino_farm", &Start { prey: Some("yellow".into()), ..Start::default() }).unwrap();
    let posted: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r.0 == "POST").map(|r| r.2.clone()).collect();
    assert_eq!(posted, [
        json!({"action": "start", "routine": "spectris_farm",
               "request": {"targets": ["Platforms", "Drones"], "prey": "yellow", "max_hp": 2000, "platform_hp": 4250}, "source": "cli"}),
        json!({"action": "start", "routine": "spectris_farm", "request": {"targets": ["Drones"], "prey": "yellow", "max_hp": 1000000,
               "farm_set_slots": [2, 3, 4, 5, 6, 7]}, "source": "cli"}),
    ]);
}

#[test]
fn exrun_fires_on_one_yellow_drone_at_a_time_with_the_six_launcher_fit() {
    let (base, seen) = dashboard(actions);
    client(base, true).start("exrun_drones", &Start::default()).unwrap();
    let requests = seen.lock().unwrap();
    let post = requests.iter().find(|r| r.0 == "POST").unwrap();
    assert_eq!(post.2, json!({"action":"start", "routine":"spectris_farm", "source":"cli",
        "request":{"targets":["Drones"], "prey":"yellow", "max_hp":2000, "one_at_a_time":true,
                   "farm_set_slots":[2,3,4,5,6,7]}}));
}

#[test]
fn tokenless_routines_send_only_their_own_request() {
    let (base, seen) = dashboard(actions);
    let wingman = client(base, true);
    wingman.start("ship_change", &Start { ship: Some("Hel".into()), stay: true, ..Start::default() }).unwrap();
    wingman.start("ship_change", &Start { undock: true, ..Start::default() }).unwrap();
    wingman.start("travel", &Start { sector: Some("HATIR".into()), ..Start::default() }).unwrap();
    wingman.start("auto_mine", &Start::default()).unwrap();
    wingman.start("auto_mine", &Start { resources: Some(vec!["Water".into()]), ..Start::default() }).unwrap();
    wingman.start("auto_mine", &Start { resources: Some(vec!["Water".into()]), in_place: true, ..Start::default() }).unwrap();
    let requests: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r.0 == "POST").map(|r| r.2["request"].clone()).collect();
    assert_eq!(requests, [json!({"ship": "Hel", "undock": false}), json!({"dock": true, "undock": true}), json!({"sector": "HATIR"}),
                          json!({}), json!({"resources": ["Water"]}),
                          json!({"resources": ["Water"], "in_place": true})]);
}

#[test]
fn a_scan_needs_a_fresh_still_scene_token_and_sends_its_checks() {
    let (base, seen) = dashboard(actions);
    let wingman = client(base, true);
    // The visible context expired (99 < 100): refused before any POST.
    assert_eq!(wingman.start("scan_field", &Start::default()).unwrap(), json!({"accepted": false, "reason": "no_fresh_still_scene_token"}));
    wingman.start("approach_current_target", &Start::default()).unwrap();
    let posted: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r.0 == "POST").map(|r| r.2.clone()).collect();
    assert_eq!(posted, [json!({"action": "start", "routine": "approach_current_target", "request": {"assessment_token": "t1",
        "supervisor_assessment": {"clear_corridor": true, "aligned_heading": true, "safe_stopped_scene": true, "flight_point": true}}, "source": "cli"})]);
}

#[test]
fn a_game_that_will_not_come_forward_refuses_the_start_without_a_request() {
    let (base, seen) = dashboard(actions);
    let wingman = client(base, false);
    assert_eq!(wingman.start("auto_mine", &Start::default()).unwrap(), json!({"accepted": false, "reason": "game_window_not_foreground"}));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn status_keeps_what_reads_at_a_glance() {
    let (base, _) = dashboard(actions);
    let status = client(base, true).status().unwrap();
    assert_eq!(status, json!({"phase": "attached", "reason": "ok",
        "game": {"pid": 7, "client_size": [3840, 2160], "screen_origin": null, "window_attached": null, "observation_reason": null},
        "owner": {"owner": "auto_mine"}, "mining_resources": ["Water"], "auto_repair": {"enabled": true}, "ammo_restock": {"enabled": false},
        "routines": {"auto_mine": {"active": true, "state": "active"}},
        "fields": {"distance": {"invalid": "no_target"}, "speed": 12}}));
    let keys: Vec<&String> = status["fields"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["distance", "speed"], "in FIELDS order");
}

#[test]
fn the_switches_post_on_and_off_and_read_without_a_state() {
    let (base, seen) = dashboard(actions);
    let wingman = client(base, true);
    wingman.repair(Some("off")).unwrap();
    wingman.restock(None).unwrap();
    wingman.resources(&["Water".into(), "Titanium".into()]).unwrap();
    wingman.stop_routine("auto_mine").unwrap();
    let seen: Vec<(String, String, Value)> = seen.lock().unwrap().clone();
    assert_eq!(seen, [("POST".into(), "/api/auto-repair".into(), json!({"enabled": false})),
                      ("GET".into(), "/api/ammo-restock".into(), Value::Null),
                      ("POST".into(), "/api/mining-resources".into(), json!({"resources": ["Water", "Titanium"]})),
                      ("POST".into(), "/api/manual-actions".into(), json!({"action": "stop", "routine": "auto_mine", "source": "cli"}))]);
}

#[test]
fn an_unknown_sector_is_refused_with_the_known_ones_and_an_error_status_is_an_http_error() {
    let (base, _) = dashboard(actions);
    let wingman = client(base, true);
    let out = wingman.jump_for("nowhere at all", 1.0).unwrap();
    assert_eq!(out["reason"], json!("sector_unknown"));
    assert!(out["known"].as_array().unwrap().contains(&json!("HATIR")));
    assert_eq!(wingman.get("/missing").unwrap_err().described(), "HTTPError: HTTP Error 404: Not Found");
    let down = client("http://127.0.0.1:9".into(), true).get("/api/startup").unwrap_err();
    assert_eq!(down.kind, "URLError");
}

#[test]
fn the_dashboard_url_comes_from_the_listener_file_or_the_port() {
    let dir = std::env::temp_dir().join(format!("wingman-url-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = dir.join("listener.json");
    assert_eq!(dashboard_url(None, &listener), "http://127.0.0.1:8765", "no file: the default port");
    std::fs::write(&listener, r#"{"url": "http://127.0.0.1:9001/"}"#).unwrap();
    assert_eq!(dashboard_url(None, &listener), "http://127.0.0.1:9001");
    assert_eq!(dashboard_url(Some(8800), &listener), "http://127.0.0.1:8800", "a port given wins");
    std::fs::remove_file(&listener).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

const EVENTS: &str = r#"{"utc": "2026-11-24T08:59:35.120Z", "mono": 1.5, "source": "launcher", "kind": "started", "run_id": null, "detail": {"port": 8765}}
{"utc": "2026-11-24T09:00:01.004Z", "mono": 2.5, "source": "controller", "kind": "run_arming", "run_id": "manual-assist-0123456789abcdef", "detail": {"routine": "spectris_farm", "assessment": {"prey": "blue", "name": "Café"}}}
{"utc": "2026-11-24T09:00:02.999Z", "mono": 3.5, "source": "spectris_farm", "kind": "error", "run_id": "manual-assist-0123456789abcdef", "detail": {"error": "RuntimeError: x", "traceback": "Traceback (most recent call last):\n  File \"a.py\"\nRuntimeError: x\n", "state": "look"}}
{"utc": "bad", "mono": 4.5, "source": "controller", "kind": "run_ended", "run_id": "manual-assist-0123456789abcdef", "detail": {"routine": "spectris_farm", "stop": "auto", "cause": "RuntimeError: x", "stopped_by": "explicit stop: panel switch", "routine_reason": "RuntimeError: x"}}
{"mono": 5.5, "kind": "stop_everything", "detail": {"source": "stop everything (cli)"}}
"#;

/// The lines without their local time (a valid one is HH:MM:SS.mmm, else "?").
fn untimed(lines: Vec<String>) -> Vec<String> {
    let mut out = vec![lines[0].split(": ").next().unwrap().to_string()];
    for line in &lines[1..] {
        if let Some((at, rest)) = line.split_once(' ').filter(|(at, _)| at.len() == 12 || *at == "?") {
            assert!(at == "?" || at.as_bytes()[8] == b'.', "{at}");
            out.push(rest.to_string());
        } else {
            out.push(line.clone());
        }
    }
    out
}

#[test]
fn the_log_reads_as_python_prints_it() {
    let dir = std::env::temp_dir().join(format!("wingman-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("20261124-085935-test.jsonl");
    std::fs::write(&file, EVENTS).unwrap();
    // Each list is wingman.log(path=...) of the same file under Python, time stripped.
    let arming = format!(r#"controller     run_arming               89abcdef routine="spectris_farm" assessment={{"prey": "blue", "name": "Caf{}u00e9"}}"#, '\\');
    let error = "spectris_farm  error                    89abcdef error=\"RuntimeError: x\" state=\"look\"\n    Traceback (most recent call last):\n      File \"a.py\"\n    RuntimeError: x";
    let ended = r#"controller     run_ended                89abcdef routine="spectris_farm" stop="auto" cause="RuntimeError: x" stopped_by="explicit stop: panel switch" routine_reason="RuntimeError: x""#;
    let everything = r#"?              stop_everything                   source="stop everything (cli)""#;
    assert_eq!(untimed(log(50, None, false, Some(&file), None)),
               ["log", "launcher       started                           port=8765", arming.as_str(), error, ended, everything]);
    assert_eq!(untimed(log(50, None, true, Some(&file), None)),
               ["log", "last run manual-assist-0123456789abcdef (spectris_farm): AUTO stop - RuntimeError: x (stopped by: explicit stop: panel switch); the routine reported: RuntimeError: x",
                arming.as_str(), error, ended, everything]);
    assert_eq!(untimed(log(2, Some("89abcdef"), false, Some(&file), None)), ["log", error, ended]);
    let empty = dir.join("events");
    std::fs::create_dir_all(&empty).unwrap();
    assert_eq!(log(50, None, false, None, Some(&empty)), ["no event log yet: the dashboard writes one per start"]);
    std::fs::remove_file(&file).unwrap();
    std::fs::remove_dir(&empty).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
fn the_cli_refuses_an_unknown_command_or_choice_with_exit_2() {
    let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(bsgo::wingman::main(&args(&["dance"])), 2);
    assert_eq!(bsgo::wingman::main(&args(&[])), 2);
    assert_eq!(bsgo::wingman::main(&args(&["switch", "nowhere"])), 2);
    assert_eq!(bsgo::wingman::main(&args(&["--port", "x", "status"])), 2);
}
