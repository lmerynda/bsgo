//! Wingman's event log: why it stopped, what it was doing, what it decided (`event_log.py`).
//!
//! One JSON line per event, appended to one file per dashboard start
//! (`logs/mining/dashboard-launcher/events/<UTC start>-<launcher id>.jsonl`):
//!
//! ```text
//! {"utc": "2026-11-24T08:49:45.327Z", "mono": 83998.093, "source": "controller",
//!  "kind": "stop_requested", "run_id": "manual-assist-...", "detail": {...}}
//! ```
//!
//! The log is process-wide: the launcher opens it once (`start`) and every layer calls
//! `emit`. With no log open `emit` does nothing, and a failed write is swallowed: the log
//! never breaks or slows a run. While a routine runs (`RunGuard`), events without their
//! own run_id are filed under it.

use crate::{clock, pyjson};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct Log {
    path: Option<PathBuf>,
    run: Option<String>,
}

static LOG: Mutex<Log> = Mutex::new(Log { path: None, run: None });

/// Append every later event to `path` (created with its folder).
pub fn start(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref().to_path_buf();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    log.path = Some(path.clone());
    log.run = None;
    path
}

pub fn stop() {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    log.path = None;
    log.run = None;
}

pub fn current() -> Option<PathBuf> {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).path.clone()
}

/// Append one event; never fails. `detail` is a JSON object (or null for none).
pub fn emit(source: &str, kind: &str, run_id: Option<&str>, detail: Value) {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = log.path.clone() else { return };
    let detail = match detail {
        Value::Null => Value::Object(Map::new()),
        other => other,
    };
    let run = run_id.map(str::to_string).or_else(|| log.run.clone());
    let row = json!({"utc": clock::utc_millis_z(), "mono": pyjson::float(pyjson::round_to(clock::monotonic(), 3)),
                     "source": source, "kind": kind, "run_id": run, "detail": detail});
    if let Ok(text) = pyjson::dumps(&row, pyjson::DEFAULT)
        && let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = out.write_all((text + "\n").as_bytes());
    }
}

/// An error with its cause chain in place of Python's traceback.
pub fn error(source: &str, kind: &str, error: &dyn std::error::Error, run_id: Option<&str>, detail: Value) {
    let mut chain = String::new();
    let mut cause = error.source();
    while let Some(c) = cause {
        chain.push_str(&format!("caused by: {c}\n"));
        cause = c.source();
    }
    let mut map = match detail {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let mut full = Map::new();
    full.insert("error".into(), Value::String(error.to_string()));
    full.insert("traceback".into(), if chain.is_empty() { Value::Null } else { Value::String(chain) });
    full.append(&mut map);
    emit(source, kind, run_id, Value::Object(full));
}

/// While alive, events emitted without a run_id belong to `run_id`.
pub struct RunGuard(String);

pub fn run(run_id: &str) -> RunGuard {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).run = Some(run_id.to_string());
    RunGuard(run_id.to_string())
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
        if log.run.as_deref() == Some(self.0.as_str()) {
            log.run = None;
        }
    }
}

/// The logs in `directory`, oldest first (names start with the UTC start time).
pub fn files(directory: impl AsRef<Path>) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    out.sort();
    out
}

/// Every readable event in one log; a torn last line is skipped.
pub fn read(path: impl AsRef<Path>) -> Vec<Map<String, Value>> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|line| match serde_json::from_str(line) {
        Ok(Value::Object(row)) => Some(row),
        _ => None,
    }).collect()
}

/// What ends a run, as the controller logs it; `why` looks back from the last one.
pub const RUN_END: &str = "run_ended";

/// A run's stop request is its cancel file's text, written once by whoever stopped it first.
pub const USER_STOP: &str = "explicit stop: ";
pub const AUTO_STOP: &str = "auto stop: ";

/// Endings where Windows, not the game, got in the way.
pub const INTERRUPTIONS: [&str; 6] = ["SendInput inserted", "not the exact foreground window", "covered by a different window",
                                      "occluded", "not foreground", "game_window_not_in_front"];

/// Whether a run ended on a Windows interruption.
pub fn interrupted(cause: Option<&str>) -> bool {
    let cause = cause.unwrap_or("");
    INTERRUPTIONS.iter().any(|text| cause.contains(text))
}

/// How a run ended: ("manual", what the user used) or ("auto", the concrete cause).
pub fn classify(stopped_by: Option<&str>, reason: Option<&str>) -> (&'static str, String) {
    let text = stopped_by.unwrap_or("").trim();
    if let Some(rest) = text.strip_prefix(USER_STOP) {
        return ("manual", if rest.is_empty() { "unknown".into() } else { rest.into() });
    }
    if let Some(rest) = text.strip_prefix(AUTO_STOP) {
        return ("auto", if rest.is_empty() { "unknown".into() } else { rest.into() });
    }
    if !text.is_empty() {
        return ("auto", text.into());
    }
    ("auto", reason.filter(|r| !r.is_empty()).unwrap_or("ended").into())
}

fn kind(row: &Map<String, Value>) -> Option<&str> {
    row.get("kind").and_then(Value::as_str)
}

/// The events leading up to the last run's end, and that end.
pub fn why(rows: &[Map<String, Value>], before: usize) -> Vec<Map<String, Value>> {
    let ends: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| kind(r) == Some(RUN_END)).map(|(i, _)| i).collect();
    let Some(&end) = ends.last() else {
        return rows[rows.len().saturating_sub(before)..].to_vec();
    };
    let run_id = rows[end].get("run_id").cloned().unwrap_or(Value::Null);
    let begin = rows.iter().position(|r| r.get("run_id").cloned().unwrap_or(Value::Null) == run_id && kind(r) == Some("run_arming"))
        .unwrap_or(end.saturating_sub(before));
    let mut window: Vec<Map<String, Value>> = rows[begin..=end].to_vec();
    if window.len() > before {
        let split = window.len() - before;
        let mut lifecycle: Vec<_> = window[..split].iter().filter(|r| matches!(r.get("source").and_then(Value::as_str),
            Some("launcher" | "session" | "controller" | "hotkeys"))).cloned().collect();
        lifecycle.extend_from_slice(&window[split..]);
        window = lifecycle;
    }
    let mut after = 0;
    for row in &rows[end + 1..] {
        if kind(row) == Some("run_arming") {
            break;
        }
        window.push(row.clone());
        after += 1;
        if after >= 10 {
            break;
        }
    }
    window
}

/// `f"{text:<width}"`: padded with spaces to `width` characters.
fn padded(text: &str, width: usize) -> String {
    format!("{text:<width$}")
}

/// One event as a terminal line: local time, source, kind, run, detail.
pub fn line(row: &Map<String, Value>) -> String {
    let at = row.get("utc").and_then(Value::as_str)
        .and_then(|utc| chrono::DateTime::parse_from_rfc3339(&utc.replace('Z', "+00:00")).ok())
        .map_or_else(|| "?".to_string(), |at| at.with_timezone(&chrono::Local).format("%H:%M:%S%.3f").to_string());
    let mut detail = row.get("detail").and_then(Value::as_object).cloned().unwrap_or_default();
    let trace = detail.shift_remove("traceback").filter(|t| !t.is_null());
    let text_of = |key: &str| row.get(key).map_or_else(|| "?".to_string(), pyjson::py_str);
    let run_id = row.get("run_id").and_then(Value::as_str).unwrap_or("");
    let tail: String = run_id.chars().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect();
    let pairs: Vec<String> = detail.iter()
        .map(|(key, value)| format!("{key}={}", pyjson::dumps(value, pyjson::DEFAULT).unwrap_or_default())).collect();
    let mut text = format!("{at} {} {} {} ", padded(&text_of("source"), 14), padded(&text_of("kind"), 24), padded(&tail, 8))
        + &pairs.join(" ");
    if let Some(trace) = trace {
        text += &format!("\n    {}", pyjson::py_str(&trace).trim_end().replace('\n', "\n    "));
    }
    text.trim_end().to_string()
}
