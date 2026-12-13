//! tools/offline-bot/tests/test_stats_bench.py and test_stats_stops.py, reproduced: Auto-mine's
//! rocks per hour with the time lost after auto stops, and the history's stop column, from run
//! folders as the dashboard leaves them.

use bsgo::pyjson::{self, round_to};
use bsgo::stats::{bench, ingest, main, stops};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-stats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dump(path: &Path, value: &Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, pyjson::dumps(value, pyjson::DEFAULT).unwrap()).unwrap();
}

fn mining_run(root: &Path, name: &str, started: &str, ended: &str, rocks: i64, sector: &str, stop: Option<Value>, mode: &str) {
    let folder = root.join(name).join("mining");
    dump(&folder.join("manifest.json"), &json!({"started_utc": started}));
    let targets: Vec<Value> = (0..rocks).map(|n| json!({"identity": format!("asteroid:hp:{n}"), "resource": "Tylium", "distance": 600,
        "outcome": "mined", "yield": 8000, "mined_at": 1.8e9 + n as f64})).collect();
    dump(&folder.join("report.json"), &json!({"run_id": name, "mode": mode, "ended_utc": ended,
        "result": {"state": "recorded", "reason": "field_dry", "sector": sector, "targets": targets}}));
    if let Some(stop) = stop {
        dump(&root.join(name).join("stop.json"), &stop);
    }
}

fn auto() -> Option<Value> {
    Some(json!({"stop": "auto", "stopped_by": null, "cause": "field_dry"}))
}

#[test]
fn pace_running_and_with_the_time_lost_after_auto_stops() {
    let s = Scratch::new("pace");
    let d = &s.0;
    mining_run(d, "a", "2026-11-28T01:00:00+00:00", "2026-11-28T02:00:00+00:00", 30, "HATIR", auto(), "native_mining");
    mining_run(d, "b", "2026-11-28T02:20:00+00:00", "2026-11-28T02:50:00+00:00", 10, "H?IR",
               Some(json!({"stop": "auto", "stopped_by": null, "cause": "RuntimeError: galaxy_map_left_open"})), "native_mining");
    mining_run(d, "c", "2026-11-28T05:50:00+00:00", "2026-11-28T06:20:00+00:00", 5, "H???? ??",
               Some(json!({"stop": "manual", "stopped_by": "explicit stop: panel switch", "cause": "panel switch"})), "native_mining");
    mining_run(d, "d", "2026-11-28T07:00:00+00:00", "2026-11-28T07:30:00+00:00", 0, "HATIR", auto(), "native_mining");
    let db = d.join("stats.sqlite");
    assert_eq!(ingest(d, &db).unwrap(), 4);
    let out = bench(&db, Some("2026-11-27 00:00"), None, 7, 60.0).unwrap();
    assert_eq!((&out["runs"], &out["hours_running"], &out["rocks"]), (&json!(4), &json!(2.5), &json!(45)));
    assert_eq!(out["rocks_per_hour"], json!(18.0));
    assert_eq!(out["yield_per_hour"], json!(144000));
    assert_eq!(out["hours_lost_after_auto_stops"], json!(round_to(80.0 / 60.0, 2)), "20 min, then 60 of 180");
    assert_eq!(out["rocks_per_hour_with_lost"], json!(round_to(45.0 / (2.5 + 80.0 / 60.0), 1)));
    assert_eq!(out["auto_stops"], 3);
    assert_eq!(out["auto_stop_causes"], json!({"field_dry": 2, "RuntimeError: galaxy_map_left_open": 1}));
    assert_eq!(out["sectors"]["HATIR"], json!({"runs": 3, "hours": 2.0, "rocks": 40, "rocks_per_hour": 20.0}));
    assert_eq!(out["sectors"]["unknown"]["rocks"], 5);
    assert_eq!(ingest(d, &db).unwrap(), 0, "unchanged runs are not loaded again");
}

#[test]
fn a_window_holds_only_the_runs_started_in_it() {
    let s = Scratch::new("window");
    let d = &s.0;
    mining_run(d, "before", "2026-11-27T10:00:00+00:00", "2026-11-27T11:00:00+00:00", 40, "HATIR", None, "native_mining");
    mining_run(d, "after", "2026-11-28T10:00:00+00:00", "2026-11-28T11:00:00+00:00", 12, "HATIR", None, "native_mining");
    mining_run(d, "farm", "2026-11-28T12:00:00+00:00", "2026-11-28T13:00:00+00:00", 0, "HATIR", None, "native_spectris_farm");
    let db = d.join("stats.sqlite");
    ingest(d, &db).unwrap();
    assert_eq!(bench(&db, None, Some("2026-11-28 00:00"), 7, 60.0).unwrap()["rocks"], 40);
    assert_eq!(bench(&db, Some("2026-11-28 00:00"), None, 7, 60.0).unwrap()["rocks"], 12);
    assert_eq!(bench(&db, Some("2026-11-28 00:00"), None, 7, 60.0).unwrap()["runs"], 1, "Auto-mine runs only");
}

#[test]
fn an_empty_window_has_no_pace() {
    let s = Scratch::new("empty");
    let out = bench(&s.0.join("stats.sqlite"), Some("2026-11-28 00:00"), None, 7, 60.0).unwrap();
    assert_eq!((&out["runs"], &out["rocks"], &out["rocks_per_hour"], &out["rocks_per_hour_with_lost"]),
               (&json!(0), &json!(0), &Value::Null, &Value::Null));
}

#[test]
fn the_cli_prints_the_bench() {
    let s = Scratch::new("cli");
    let d = &s.0;
    mining_run(d, "a", "2026-11-28T01:00:00+00:00", "2026-11-28T02:00:00+00:00", 7, "HATIR", None, "native_mining");
    let db = d.join("stats.sqlite");
    ingest(d, &db).unwrap();
    let args: Vec<String> = ["--db", db.to_str().unwrap(), "bench", "--since", "2026-11-27 00:00"].iter().map(|s| s.to_string()).collect();
    let out: Value = serde_json::from_str(&main(&args).unwrap()).unwrap();
    assert_eq!(out["rocks_per_hour"], json!(7.0));
}

fn run_folder(root: &Path, name: &str, started: &str, ended: &str, reason: &str, stop: Option<Value>) {
    let mode = root.join(name).join("spectris_farm");
    dump(&mode.join("manifest.json"), &json!({"started_utc": started}));
    dump(&mode.join("report.json"), &json!({"run_id": name, "mode": "native_spectris_farm", "ended_utc": ended,
        "result": {"state": "recorded", "reason": reason}}));
    if let Some(stop) = stop {
        dump(&root.join(name).join("stop.json"), &stop);
    }
}

#[test]
fn auto_stops_are_listed_and_counted_apart_from_the_users_with_their_causes() {
    let s = Scratch::new("stops");
    let d = &s.0;
    run_folder(d, "manual-assist-a", "2026-11-24T08:19:56+00:00", "2026-11-24T08:30:00+00:00", "stopped",
               Some(json!({"stop": "manual", "stopped_by": "explicit stop: panel switch", "cause": "panel switch"})));
    let capture = "dashboard closing: session ended: source_failure: NativeCaptureError: Window capture timed out";
    run_folder(d, "manual-assist-b", "2026-11-24T08:31:00+00:00", "2026-11-24T08:49:45+00:00",
               "NativeCaptureError: Target window is not foreground",
               Some(json!({"stop": "auto", "stopped_by": format!("auto stop: {capture}"), "cause": capture})));
    run_folder(d, "manual-assist-c", "2026-11-24T08:59:00+00:00", "2026-11-24T09:20:00+00:00",
               "game_disconnected: own-ship hull unread for 60 s",
               Some(json!({"stop": "auto", "stopped_by": null, "cause": "game_disconnected: own-ship hull unread for 60 s"})));
    run_folder(d, "outside-the-dashboard", "2026-11-24T07:00:00+00:00", "2026-11-24T07:10:00+00:00", "finished", None);
    let db = d.join("stats.sqlite");
    assert_eq!(ingest(d, &db).unwrap(), 4);
    let auto = stops(&db, 7, 20, true).unwrap();
    let ids: Vec<&str> = auto["runs"].as_array().unwrap().iter().map(|r| r["run_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["manual-assist-c", "manual-assist-b"]);
    assert_eq!(auto["runs"][1]["cause"], capture);
    assert_eq!(auto["counts"].as_array().unwrap().iter().map(|r| r["runs"].as_i64().unwrap()).sum::<i64>(), 2);
    let every = stops(&db, 7, 20, false).unwrap();
    let mut counts: Vec<(String, i64)> = every["counts"].as_array().unwrap().iter()
        .map(|r| (r["stop"].as_str().unwrap().to_string(), r["runs"].as_i64().unwrap())).collect();
    counts.sort();
    assert_eq!(counts, [("auto".to_string(), 1), ("auto".to_string(), 1), ("manual".to_string(), 1)]);
    assert!(!every["runs"].as_array().unwrap().iter().any(|r| r["run_id"] == "outside-the-dashboard"));
}
