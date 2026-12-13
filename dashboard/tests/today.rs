//! tools/offline-bot/tests/test_today.py, reproduced: the panels' Today read from run folders
//! as Wingman writes them.

use bsgo::day_stats::{day_of, day_start, today};
use bsgo::npc_stats::RunRecorder;
use chrono::{Local, NaiveDateTime, TimeZone};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn at(text: &str) -> f64 {
    let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap();
    Local.from_local_datetime(&naive).earliest().unwrap().timestamp() as f64
}

fn write(path: &Path, rows: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = rows.iter().map(|r| bsgo::pyjson::dumps(r, bsgo::pyjson::DEFAULT).unwrap() + "\n").collect();
    std::fs::write(path, text).unwrap();
}

fn mined(when: &str, resource: &str, amount: i64) -> Value {
    json!({"at": at(when), "decision": "mined", "resource": resource, "amount": amount})
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-today-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
    fn runs(&self) -> PathBuf {
        self.0.join("runs")
    }
    fn npc(&self) -> PathBuf {
        self.0.join("npc-stats")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_day_turns_at_eight_in_the_morning_not_at_midnight() {
    assert_eq!(day_of(at("2026-11-30 00:30:00")), "2026-11-29");
    assert_eq!(day_of(at("2026-11-30 07:59:59")), "2026-11-29");
    assert_eq!(day_of(at("2026-11-30 08:00:00")), "2026-11-30");
    assert_eq!(day_start(at("2026-11-30 01:00:00")), at("2026-11-29 08:00:00"));
}

#[test]
fn an_empty_day_is_all_zero() {
    let s = Scratch::new("empty");
    let day = today(&s.runs(), &s.npc(), Some(at("2026-11-30 01:00:00")));
    assert_eq!(day["day"], "2026-11-29");
    assert_eq!(day["mining"], json!({"runs": 0, "minutes": 0, "rocks": 0, "rocks_per_hour": null, "resources": {}}));
    assert_eq!((&day["npc"]["kills"], &day["npc"]["runs"], &day["npc"]["cubits"]), (&json!(0), &json!(0), &json!(0)));
    // /api/today's bytes as Python wrote them: ints where Python's sums of nothing were ints.
    let npc = String::from_utf8(bsgo::pyjson::api_bytes(&day["npc"]).unwrap()).unwrap();
    assert!(npc.contains("\"seconds\": 0,"), "{npc}");
    let mining = String::from_utf8(bsgo::pyjson::api_bytes(&day["mining"]).unwrap()).unwrap();
    assert_eq!(mining, r#"{"runs": 0, "minutes": 0, "rocks": 0, "rocks_per_hour": null, "resources": {}}"#);
    let since = String::from_utf8(bsgo::pyjson::api_bytes(&day["since"]).unwrap()).unwrap();
    assert!(since.ends_with(".0"), "since is a float timestamp in Python: {since}");
}

#[test]
fn mining_counts_rocks_after_eight_across_runs_including_one_still_running() {
    let s = Scratch::new("mining");
    write(&s.runs().join("run-a").join("mining").join("timeline.jsonl"), &[
        json!({"at": at("2026-11-29 07:30:00"), "step": "choosing"}),
        mined("2026-11-29 07:50:00", "Water", 3000),
        mined("2026-11-29 23:10:00", "Water", 3268),
        mined("2026-11-29 23:40:00", "Titanium", 12000),
        json!({"at": at("2026-11-30 00:10:00"), "step": "ended"})]);
    let b = s.runs().join("run-b").join("mining").join("timeline.jsonl");
    write(&b, &[json!({"at": at("2026-11-30 00:20:00"), "step": "choosing"}), mined("2026-11-30 00:35:00", "Water", 2477)]);
    std::fs::OpenOptions::new().append(true).open(&b).unwrap().write_all(br#"{"at": 17960"#).unwrap();
    let mining = &today(&s.runs(), &s.npc(), Some(at("2026-11-30 00:50:00")))["mining"];
    assert_eq!(mining["resources"], json!({"Titanium": {"rocks": 1, "amount": 12000}, "Water": {"rocks": 2, "amount": 5745}}));
    assert_eq!((&mining["runs"], &mining["rocks"], &mining["minutes"]), (&json!(2), &json!(3), &json!(75)));
    assert_eq!(mining["rocks_per_hour"], json!(2.4));
}

#[test]
fn cubits_are_npc_pay_from_fights_and_farms_since_eight_only() {
    let s = Scratch::new("cubits");
    let runs = s.runs();
    write(&runs.join("fight").join("rewards.jsonl"), &[
        json!({"at": at("2026-11-29 07:00:00"), "amount": 500, "item": "Cubits"}),
        json!({"at": at("2026-11-29 22:00:00"), "amount": 377, "item": "Cubits"}),
        json!({"at": at("2026-11-29 22:01:00"), "amount": 1200, "item": "Titanium"})]);
    std::fs::create_dir(runs.join("fight").join("npc_fight")).unwrap();
    write(&runs.join("farm").join("rewards.jsonl"), &[json!({"at": at("2026-11-30 01:00:00"), "amount": 1326, "item": "Cubits"})]);
    std::fs::create_dir(runs.join("farm").join("spectris_farm")).unwrap();
    write(&runs.join("mine").join("rewards.jsonl"), &[json!({"at": at("2026-11-29 23:00:00"), "amount": 90, "item": "Cubits"})]);
    std::fs::create_dir(runs.join("mine").join("mining")).unwrap();
    assert_eq!(today(&runs, &s.npc(), Some(at("2026-11-30 02:00:00")))["npc"]["cubits"], 1703);
}

#[test]
fn a_fight_crossing_eight_counts_its_kills_after_eight_in_the_new_day() {
    let s = Scratch::new("fight");
    let clock = Arc::new(Mutex::new(at("2026-11-30 07:40:00")));
    let reader = clock.clone();
    let mut recorder = RunRecorder::new(s.npc(), "fight-1", Some(Box::new(move || *reader.lock().unwrap())), 2.0);
    let counters = |kills: i64, engaged: i64| json!({"kills": kills, "engaged": engaged}).as_object().unwrap().clone();
    assert!(recorder.record(&counters(4, 5), true, false));
    *clock.lock().unwrap() = at("2026-11-30 08:20:00");
    assert!(recorder.record(&counters(10, 12), true, true));
    let before = &today(&s.runs(), &s.npc(), Some(at("2026-11-30 07:59:00")))["npc"];
    let after = &today(&s.runs(), &s.npc(), Some(at("2026-11-30 08:30:00")))["npc"];
    assert_eq!((&before["kills"], &after["kills"]), (&json!(4), &json!(6)));
    assert_eq!((&after["runs"], &after["seconds"]), (&json!(1), &json!(1200.0)));
}
