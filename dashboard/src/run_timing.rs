//! Where a mining run's time went, worst first: a reading of its saved files only (`run_timing.py`).
//!
//! - steps: seconds per Auto-mine step from mining/timeline.jsonl, with how often each was entered;
//! - rocks: mined rocks, and the seconds per rock over the run;
//! - passes: each scan pass's seconds, clicks, Z presses, clicks that found no asteroid and
//!   how late its frames were read (published - acquired).
//!
//! Errors carry Python's exception class and message (`ValueError: ...`, `KeyError: 'at'`):
//! `stats` skips a run on them as Python did. Timeline times are read as floats.

use crate::pyjson::{self, float, round_to};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub type TimingError = String;

pub(crate) fn key_error(key: &str) -> TimingError {
    format!("KeyError: {}", pyjson::str_repr(key))
}

pub(crate) fn get<'a>(row: &'a Map<String, Value>, key: &str) -> Result<&'a Value, TimingError> {
    row.get(key).ok_or_else(|| key_error(key))
}

pub(crate) fn num(value: &Value) -> Result<f64, TimingError> {
    match value {
        Value::Number(n) => Ok(n.as_f64().unwrap()),
        Value::Bool(b) => Ok(*b as u8 as f64),
        other => Err(format!("TypeError: unsupported operand type(s): '{}'", pyjson::py_repr(other))),
    }
}

/// Every non-blank line of a JSON-lines file as an object; a bad line is an error.
pub(crate) fn json_lines(path: &Path) -> Result<Vec<Map<String, Value>>, TimingError> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("OSError: {e}"))?;
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(row)) => rows.push(row),
            Ok(_) => return Err("TypeError: row is not an object".into()),
            Err(e) => return Err(format!("ValueError: {e}")),
        }
    }
    Ok(rows)
}

/// Python's sort key over JSON scalars, for `sorted({m.get("resource") ...})`.
fn resource_key(value: &Value) -> Result<String, TimingError> {
    match value {
        Value::String(s) => Ok(s.clone()),
        other => Err(format!("TypeError: resource {} is not a string", pyjson::py_repr(other))),
    }
}

/// Seconds per step, rocks mined and the run's span from one mining/timeline.jsonl.
pub fn steps(timeline: &Path) -> Result<Value, TimingError> {
    let rows = json_lines(timeline)?;
    let marks: Vec<&Map<String, Value>> = rows.iter().filter(|r| r.contains_key("step")).collect();
    let mut totals: Vec<(Value, f64, u64)> = Vec::new();
    for pair in marks.windows(2) {
        let (row, after) = (pair[0], pair[1]);
        let step = get(row, "step")?.clone();
        let seconds = num(get(after, "at")?)? - num(get(row, "at")?)?;
        match totals.iter_mut().find(|(k, _, _)| *k == step) {
            Some(entry) => {
                entry.1 += seconds;
                entry.2 += 1;
            }
            None => totals.push((step, 0.0 + seconds, 1)),
        }
    }
    let mined: Vec<&Map<String, Value>> = rows.iter().filter(|r| r.get("decision").and_then(Value::as_str) == Some("mined")).collect();
    let span = if rows.is_empty() { 0.0 } else { num(get(rows.last().unwrap(), "at")?)? - num(get(&rows[0], "at")?)? };
    let mut by_step: Vec<(Value, f64, u64)> = totals;
    // sorted(key=-seconds) on the rounded value, stable over first-entered order.
    by_step.sort_by(|a, b| round_to(b.1, 1).partial_cmp(&round_to(a.1, 1)).unwrap());
    let steps: Vec<Value> = by_step.iter().map(|(k, t, n)| json!({"step": k, "seconds": float(round_to(*t, 1)), "entered": n})).collect();
    let mut resources: Vec<String> = Vec::new();
    for m in &mined {
        let key = resource_key(m.get("resource").unwrap_or(&Value::Null))?;
        if !resources.contains(&key) {
            resources.push(key);
        }
    }
    resources.sort();
    let mut by_resource = Map::new();
    for resource in resources {
        let count = mined.iter().filter(|m| m.get("resource").and_then(Value::as_str) == Some(resource.as_str())).count();
        by_resource.insert(resource, json!(count));
    }
    let per_rock = if mined.is_empty() { Value::Null } else { float(round_to(span / mined.len() as f64, 1)) };
    Ok(json!({"seconds": float(round_to(span, 1)), "steps": steps,
              "rocks": {"mined": mined.len(), "seconds_per_rock": per_rock, "by_resource": by_resource}}))
}

/// The entries of `folder` whose name passes `name_ok`; Windows globs ignore case, so the name
/// is lowercased there first.
pub(crate) fn glob_files(folder: &Path, name_ok: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    entries.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str())
        .is_some_and(|n| name_ok(&if cfg!(windows) { n.to_lowercase() } else { n.to_string() }))).collect()
}

/// `sorted(glob(...))` / `sorted(Path.glob(...))` on Windows: case-insensitive path order.
pub(crate) fn sort_paths(paths: &mut [PathBuf]) {
    paths.sort_by_key(|p| p.to_string_lossy().replace('/', "\\").to_lowercase());
}

/// One scan pass folder: seconds, clicks, Z presses, clicks on no asteroid and frame lag.
pub fn scan_pass(folder: &Path) -> Value {
    let (mut acquired, mut published, mut events) = (Vec::new(), Vec::new(), Vec::new());
    for path in glob_files(&folder.join("trace"), |n| n.ends_with("-000001.jsonl")) {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let Ok(Value::Object(row)) = serde_json::from_str::<Value>(line) else { continue };
            let Some(payload) = row.get("payload") else { continue };
            match payload.get("event").and_then(Value::as_str) {
                Some("observation") => {
                    acquired.push(payload["snapshot"]["acquired_at"].as_f64().unwrap_or(f64::NAN));
                    published.push(payload["snapshot"]["published_at"].as_f64().unwrap_or(f64::NAN));
                }
                Some("input_request") => events.push(payload["record"]["at"].as_f64().unwrap_or(f64::NAN)),
                _ => {}
            }
        }
    }
    let scan: Map<String, Value> = std::fs::read_to_string(folder.join("visible-scan.json")).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let visible = scan.get("visible_scan").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let rows: Vec<Value> = visible.get("rows").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    let lag: Vec<f64> = acquired.iter().zip(&published).map(|(a, p)| p - a).collect();
    let times: Vec<f64> = acquired.iter().chain(&events).copied().collect();
    let seconds = if times.is_empty() { 0.0 } else {
        round_to(times.iter().cloned().fold(f64::MIN, f64::max) - times.iter().cloned().fold(f64::MAX, f64::min), 1)
    };
    let median = if lag.is_empty() { Value::Null } else { float(round_to(python_median(&lag), 2)) };
    let max = if lag.is_empty() { Value::Null } else { float(round_to(lag.iter().cloned().fold(f64::MIN, f64::max), 2)) };
    json!({"pass": folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
           "seconds": float(seconds), "reason": scan.get("reason").cloned().unwrap_or(Value::Null),
           "clicks": visible.get("clicks_sent").cloned().unwrap_or(Value::Null),
           "z": visible.get("scan_inputs_sent").cloned().unwrap_or(Value::Null),
           "no_asteroid": rows.iter().filter(|r| r.get("status").and_then(Value::as_str) == Some("selection_unverified")).count(),
           "frame_lag_median": median, "frame_lag_max": max})
}

/// `statistics.median`: the middle value, or the mean of the middle two.
fn python_median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0 }
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Bool(true) => true,
    }
}

fn or_zero(value: &Value) -> i64 {
    if truthy(value) { value.as_i64().unwrap_or(0) } else { 0 }
}

/// The whole run: its steps (when it has a timeline), every scan pass and their totals.
pub fn timing(run: &Path) -> Result<Value, TimingError> {
    let timeline = run.join("mining").join("timeline.jsonl");
    let mut out = if timeline.exists() { steps(&timeline)?.as_object().unwrap().clone() } else { Map::new() };
    // sorted(glob.glob(...)): plain string order, case and all.
    let mut folders = glob_files(run, |n| n.starts_with("scan-"));
    folders.sort();
    let passes: Vec<Value> = folders.iter().map(|f| scan_pass(f)).collect();
    let seconds: f64 = passes.iter().map(|p| p["seconds"].as_f64().unwrap()).fold(0.0, |a, b| a + b);
    // Python's round(sum(...), 1): the int 0 for a run with no scan passes, a float otherwise.
    let seconds = if passes.is_empty() { json!(0) } else { float(round_to(seconds, 1)) };
    let totals = json!({"seconds": seconds,
                        "clicks": passes.iter().map(|p| or_zero(&p["clicks"])).sum::<i64>(),
                        "z": passes.iter().map(|p| or_zero(&p["z"])).sum::<i64>(),
                        "no_asteroid": passes.iter().map(|p| p["no_asteroid"].as_i64().unwrap()).sum::<i64>(),
                        "blocked": passes.iter().filter(|p| p["reason"].as_str().is_some_and(|r| r.contains("required"))).count()});
    out.insert("passes".into(), Value::Array(passes));
    out.insert("pass_totals".into(), totals);
    Ok(Value::Object(out))
}

/// `python -m bsgo_offline.run_timing <run folder>`: the timing as `json.dump(indent=1)`.
pub fn main(args: &[String]) -> Result<String, String> {
    let [run] = args else { return Err("usage: run_timing <run>".into()) };
    let value = timing(Path::new(run))?;
    Ok(pyjson::dumps(&value, pyjson::Options { indent: Some(1), ..pyjson::DEFAULT }).map_err(|e| e.to_string())?)
}
