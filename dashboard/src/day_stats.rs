//! Today's totals for the panels: Auto-mine's rocks and Auto-fight's kills and Cubits, live
//! (`day_stats.py`).
//!
//! A Wingman day starts at 08:00 on this PC's clock. Mining and Cubits are read from the run
//! folders as they are written: each Auto-mine run's mining/timeline.jsonl and each run's
//! rewards.jsonl, so a running run counts too.

use crate::pyjson::{float, round_int, round_to};
use chrono::{Local, NaiveDate, TimeZone};
use serde_json::{Map, Value, json};
use std::path::Path;

pub const DAY_START_HOUR: i64 = 8;
/// Auto-fight and the farms; their Cubits are NPC pay.
pub const NPC_FOLDERS: [&str; 2] = ["npc_fight", "spectris_farm"];

fn local(epoch: f64) -> chrono::NaiveDateTime {
    let seconds = epoch.floor();
    let nanos = ((epoch - seconds) * 1e9).round().min(999_999_999.0) as u32;
    Local.timestamp_opt(seconds as i64, nanos).earliest().expect("epoch in range").naive_local()
}

/// The Wingman day an instant belongs to, "YYYY-MM-DD" (the date its 08:00 start fell on).
pub fn day_of(epoch: f64) -> String {
    (local(epoch) - chrono::Duration::hours(DAY_START_HOUR)).format("%Y-%m-%d").to_string()
}

/// When the Wingman day holding `epoch` began, as an epoch.
pub fn day_start(epoch: f64) -> f64 {
    let day = NaiveDate::parse_from_str(&day_of(epoch), "%Y-%m-%d").unwrap();
    let start = day.and_hms_opt(DAY_START_HOUR as u32, 0, 0).unwrap();
    // Python's naive .timestamp(): the earlier reading of an ambiguous local time.
    let moment = Local.from_local_datetime(&start).earliest().expect("08:00 exists locally");
    moment.timestamp() as f64 + moment.timestamp_subsec_nanos() as f64 / 1e9
}

/// The rows of a JSON-lines file holding a numeric "at"; unreadable lines are skipped.
pub(crate) fn rows(path: &Path) -> Vec<Map<String, Value>> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|line| match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(row)) if row.get("at").is_some_and(Value::is_number) => Some(row),
        _ => None,
    }).collect()
}

fn at(row: &Map<String, Value>) -> f64 {
    row["at"].as_f64().unwrap()
}

pub(crate) fn mtime(path: &Path) -> Option<f64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_secs() as f64 + since.subsec_nanos() as f64 * 1e-9)
}

fn fresh(path: &Path, since: f64) -> bool {
    mtime(path).is_some_and(|m| m >= since)
}

/// `int(value or 0)` for a JSON amount.
pub(crate) fn int_or_zero(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap().trunc() as i64),
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// `<root>/*/<parts...>`: the file in every run folder that has it.
fn per_run(root: &Path, parts: &[&str]) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries.flatten().map(|e| parts.iter().fold(e.path(), |p, part| p.join(part))).filter(|p| p.is_file()).collect()
}

/// Rocks Auto-mine broke since `since`, per resource with the amount, and its running time.
pub fn mining_today(runs_root: &Path, since: f64, now: f64) -> Value {
    let mut resources: std::collections::BTreeMap<String, (i64, i64)> = Default::default();
    let (mut runs, mut seconds) = (0, 0.0);
    for timeline in per_run(runs_root, &["mining", "timeline.jsonl"]) {
        if !fresh(&timeline, since) {
            continue;
        }
        let rows: Vec<_> = rows(&timeline).into_iter().filter(|r| since <= at(r) && at(r) <= now).collect();
        if rows.is_empty() {
            continue;
        }
        runs += 1;
        seconds += at(rows.last().unwrap()) - at(&rows[0]);
        for row in &rows {
            if row.get("decision").and_then(Value::as_str) == Some("mined")
                && let Some(resource) = row.get("resource").and_then(Value::as_str) {
                let place = resources.entry(resource.to_string()).or_default();
                place.0 += 1;
                place.1 += int_or_zero(row.get("amount"));
            }
        }
    }
    let rocks: i64 = resources.values().map(|p| p.0).sum();
    let mut by_resource = Map::new();
    for (name, (count, amount)) in resources {
        by_resource.insert(name, json!({"rocks": count, "amount": amount}));
    }
    json!({"runs": runs, "minutes": round_int(seconds / 60.0), "rocks": rocks,
           "rocks_per_hour": if seconds >= 60.0 { float(round_to(rocks as f64 * 3600.0 / seconds, 1)) } else { Value::Null },
           "resources": by_resource})
}

/// Cubits the combat log paid since `since` in Auto-fight and farm runs.
pub fn cubits_today(runs_root: &Path, since: f64, now: f64) -> i64 {
    let mut total = 0;
    for rewards in per_run(runs_root, &["rewards.jsonl"]) {
        let folder = rewards.parent().unwrap();
        if !fresh(&rewards, since) || !NPC_FOLDERS.iter().any(|name| folder.join(name).is_dir()) {
            continue;
        }
        total += rows(&rewards).iter().filter(|r| r.get("item").and_then(Value::as_str) == Some("Cubits")
            && since <= at(r) && at(r) <= now).map(|r| int_or_zero(r.get("amount"))).sum::<i64>();
    }
    total
}

/// The panels' Today: {day, since, mining, npc}; never fails on missing or partial files.
pub fn today(runs_root: &Path, npc_directory: &Path, now: Option<f64>) -> Value {
    let now = now.unwrap_or_else(now_epoch);
    let since = day_start(now);
    let mut npc = crate::npc_stats::daily_summary(npc_directory, Some(now)).as_object().unwrap().clone();
    npc.shift_remove("date");
    npc.insert("cubits".into(), json!(cubits_today(runs_root, since, now)));
    json!({"day": day_of(now), "since": float(since), "mining": mining_today(runs_root, since, now), "npc": npc})
}

/// `time.time()`.
pub fn now_epoch() -> f64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    since.as_secs_f64()
}
