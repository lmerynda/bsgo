//! Auto-fight statistics: one live run, plus daily totals kept on disk (`npc_stats.py`).
//!
//! Each run writes its own counters into the file for the Wingman day it is in
//! (`<directory>/<YYYY-MM-DD>.json`), replacing its earlier entry, so totals are a plain sum
//! over runs and survive app restarts. A run crossing 08:00 closes its entry for the old day
//! and starts counting from zero in the new day's file.

use crate::day_stats::{day_of, day_start, int_or_zero, now_epoch};
use crate::pyjson::{self, float, round_to};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub const COUNTERS: [&str; 4] = ["kills", "bursts", "engaged", "skipped"];

fn read(path: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(data) if data.get("runs").is_some_and(Value::is_object) => Some(data),
        _ => None,
    }
}

/// `json.dumps(..., sort_keys=True)`: every object's keys in code-point order.
pub fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|k| (k.clone(), sort_keys(&map[k]))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

fn write(path: &Path, data: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    let text = pyjson::dumps(&sort_keys(data), pyjson::Options { indent: Some(1), ..pyjson::DEFAULT }).map_err(std::io::Error::other)?;
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

/// Records one Auto-fight run; writes at most every `interval` seconds unless forced.
pub struct RunRecorder {
    pub directory: PathBuf,
    pub run_id: String,
    pub clock: Box<dyn Fn() -> f64 + Send + Sync>,
    pub interval: f64,
    pub started: f64,
    pub day: String,
    pub day_started: f64,
    pub baseline: [i64; 4],
    /// Counters at the previous write.
    pub last: [i64; 4],
    pub last_write: Option<f64>,
    pub error: Option<String>,
}

fn counter(counters: &Map<String, Value>, name: &str) -> i64 {
    int_or_zero(counters.get(name))
}

impl RunRecorder {
    pub fn new(directory: impl AsRef<Path>, run_id: &str, clock: Option<Box<dyn Fn() -> f64 + Send + Sync>>, interval: f64) -> Self {
        let clock = clock.unwrap_or_else(|| Box::new(now_epoch));
        let started = clock();
        RunRecorder { directory: directory.as_ref().to_path_buf(), run_id: run_id.into(), clock, interval, started,
                      day: day_of(started), day_started: started, baseline: [0; 4], last: [0; 4], last_write: None, error: None }
    }

    /// Store `counters` (a JSON object of the COUNTERS); false when skipped or on a write error.
    pub fn record(&mut self, counters: &Map<String, Value>, force: bool, ended: bool) -> bool {
        let now = (self.clock)();
        if !force && self.last_write.is_some_and(|last| now - last < self.interval) {
            return false;
        }
        let result = (|| -> std::io::Result<()> {
            let today = day_of(now);
            if today != self.day {
                // Close the old day with what was recorded before 08:00; anything since then
                // counts towards the new day.
                let last: Map<String, Value> = COUNTERS.iter().zip(self.last).map(|(k, v)| (k.to_string(), json!(v))).collect();
                let (day, at) = (self.day.clone(), self.last_write.unwrap_or(now));
                self.store(&day, &last, at, true)?;
                self.day = today;
                self.day_started = day_start(now);
                self.baseline = self.last;
            }
            let day = self.day.clone();
            self.store(&day, counters, now, ended)?;
            for (index, name) in COUNTERS.iter().enumerate() {
                self.last[index] = counter(counters, name);
            }
            self.last_write = Some(now);
            Ok(())
        })();
        match result {
            Ok(()) => true,
            Err(error) => {
                // Statistics never stop the fight loop.
                self.error = Some(format!("OSError: {error}"));
                false
            }
        }
    }

    fn store(&self, day: &str, counters: &Map<String, Value>, now: f64, ended: bool) -> std::io::Result<()> {
        let path = self.directory.join(format!("{day}.json"));
        let mut data = read(&path).unwrap_or_else(|| json!({"date": day, "runs": {}}).as_object().unwrap().clone());
        let mut entry = Map::new();
        for (index, name) in COUNTERS.iter().enumerate() {
            entry.insert(name.to_string(), json!(0.max(counter(counters, name) - self.baseline[index])));
        }
        entry.insert("seconds".into(), float(round_to(0.0f64.max(now - self.day_started), 1)));
        entry.insert("started".into(), float(self.day_started));
        entry.insert("updated".into(), float(now));
        entry.insert("ended".into(), json!(ended));
        data["runs"].as_object_mut().unwrap().insert(self.run_id.clone(), Value::Object(entry));
        write(&path, &Value::Object(data))
    }
}

/// Totals for the Wingman day, plus the most recent run; never fails.
pub fn daily_summary(directory: &Path, now: Option<f64>) -> Value {
    let now = now.unwrap_or_else(now_epoch);
    let day = day_of(now);
    let data = read(&directory.join(format!("{day}.json"))).unwrap_or_else(|| json!({"runs": {}}).as_object().unwrap().clone());
    let runs: Vec<&Map<String, Value>> = data["runs"].as_object().unwrap().values().filter_map(Value::as_object).collect();
    let mut out = Map::new();
    out.insert("date".into(), json!(day));
    out.insert("runs".into(), json!(runs.len()));
    for name in COUNTERS {
        out.insert(name.into(), json!(runs.iter().map(|r| int_or_zero(r.get(name))).sum::<i64>()));
    }
    let seconds: f64 = runs.iter().map(|r| r.get("seconds").and_then(Value::as_f64).unwrap_or(0.0)).fold(0.0, |a, b| a + b);
    // Python's round(sum(...), 1): the int 0 when the day has no runs, a float otherwise.
    out.insert("seconds".into(), if runs.is_empty() { json!(0) } else { float(round_to(seconds, 1)) });
    // max(..., key=updated): the first of equal ones.
    let mut last: Option<&Map<String, Value>> = None;
    for row in &runs {
        let updated = row.get("updated").and_then(Value::as_f64).unwrap_or(0.0);
        if last.is_none_or(|l| updated > l.get("updated").and_then(Value::as_f64).unwrap_or(0.0)) {
            last = Some(row);
        }
    }
    out.insert("last_run".into(), last.map_or(Value::Null, |r| Value::Object(r.clone())));
    Value::Object(out)
}
