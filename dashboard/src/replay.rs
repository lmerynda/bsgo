//! Ordered frozen-corpus replay with explicitly synthetic acquisition timing (`replay.py`).
//!
//! Deviations: the natural sort splits on ASCII digits (Python's `\d` also takes other
//! Unicode decimal digits); the corpus-escape check normalizes the joined path lexically
//! where Python's `resolve()` also follows symlinks.

use crate::pyjson::str_repr;
use crate::sync::Event;
use serde_json::Value;
use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct FrameSample {
    pub path: PathBuf,
    pub acquisition_sequence: u64,
    pub session_epoch: u64,
    pub layout: String,
    pub acquired_at: f64,
    pub source_id: String,
    pub window_id: String,
}

/// One piece of a natural-sort key: text, or a run of digits compared as a number.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Number(String),
}

impl Ord for Part {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Part::Text(a), Part::Text(b)) => a.cmp(b),
            (Part::Number(a), Part::Number(b)) => {
                let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
                a.len().cmp(&b.len()).then_with(|| a.cmp(b))
            }
            (Part::Text(_), Part::Number(_)) => Ordering::Less,
            (Part::Number(_), Part::Text(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for Part {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `re.split(r"(\d+)", text)` as tagged parts: text and digit runs alternate, starting
/// and ending with (possibly empty) text.
fn natural(text: &str) -> Vec<Part> {
    let mut parts = vec![Part::Text(String::new())];
    for c in text.chars() {
        let digit = c.is_ascii_digit();
        match parts.last_mut().unwrap() {
            Part::Number(run) if digit => run.push(c),
            Part::Text(run) if !digit => run.push(c),
            Part::Number(_) => parts.push(Part::Text(c.to_string())),
            Part::Text(_) => parts.push(Part::Number(c.to_string())),
        }
    }
    if matches!(parts.last(), Some(Part::Number(_))) {
        parts.push(Part::Text(String::new()));
    }
    // Python numbers compare by value: equal values with different zero padding tie.
    parts.into_iter().map(|p| match p {
        Part::Number(n) => Part::Number(n.trim_start_matches('0').to_string()),
        text => text,
    }).collect()
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_string()
}

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Replay paths, retaining run boundaries while assigning fresh replay times. `interval`
/// is a synthetic spacing between acquisitions; every source-run boundary advances the
/// epoch. The source is consumed by exactly one recognition worker.
pub struct ReplaySource {
    pub manifest_path: PathBuf,
    pub rows: Vec<Value>,
    pub interval: f64,
    pub layout: String,
    clock: Box<dyn Fn() -> f64 + Send>,
    epoch: u64,
    position: usize,
    run: Option<String>,
    last_acquired: Option<f64>,
}

impl ReplaySource {
    /// Python's defaults: interval .05 s, epoch 1, layout "original", time.monotonic,
    /// no limit, every frame.
    #[allow(clippy::too_many_arguments)]
    pub fn new(manifest_path: &Path, source_run: Option<&str>, interval: f64, session_epoch: u64, layout: &str,
               clock: Box<dyn Fn() -> f64 + Send>, limit: Option<usize>, labeled_only: bool) -> Result<Self, String> {
        if !interval.is_finite() || interval < 0.0 {
            return Err("interval must be finite and nonnegative".into());
        }
        if limit == Some(0) {
            return Err("limit must be positive".into());
        }
        let manifest_path = crate::trace::resolved(manifest_path).map_err(|e| format!("OSError: {e}"))?;
        let corpus: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).map_err(|e| format!("OSError: {e}"))?)
            .map_err(|e| format!("JSONDecodeError: {e}"))?;
        let (Some(1), Some(rows)) = (corpus.get("version").and_then(Value::as_i64), corpus.get("rows").and_then(Value::as_array)) else {
            return Err("Expected frozen vision corpus manifest version 1".into());
        };
        let mut rows: Vec<Value> = rows.iter().filter(|row| row.get("kind").and_then(Value::as_str) == Some("real_capture")
            && source_run.is_none_or(|run| row.get("source_run").and_then(Value::as_str) == Some(run))
            && (!labeled_only || row.get("expected").is_some_and(truthy))).cloned().collect();
        // Frame timestamp and ordinal live in original source names. Hash names are
        // content identifiers, not an ordering or a clock.
        rows.sort_by_cached_key(|row| (text(row, "source_run"), natural(&text(row, "source")), text(row, "id")));
        if let Some(limit) = limit {
            rows.truncate(limit);
        }
        if rows.is_empty() {
            return Err(format!("No replay frames for source run {}", source_run.map_or("None".to_string(), str_repr)));
        }
        Ok(ReplaySource { manifest_path, rows, interval, layout: layout.into(), clock, epoch: session_epoch, position: 0,
                          run: None, last_acquired: None })
    }

    pub fn next_sample(&mut self, stop_event: &Event) -> Result<Option<FrameSample>, String> {
        if stop_event.is_set() || self.position >= self.rows.len() {
            return Ok(None);
        }
        if let Some(last) = self.last_acquired {
            let remaining = 0f64.max(last + self.interval - (self.clock)());
            if stop_event.wait(Some(remaining)) {
                return Ok(None);
            }
        }
        if stop_event.is_set() {
            return Ok(None);
        }
        let row = &self.rows[self.position];
        let source_run = text(row, "source_run");
        if self.run.as_ref().is_some_and(|run| *run != source_run) {
            self.epoch += 1;
        }
        self.run = Some(source_run);
        // Constrain data references to the frozen corpus directory.
        let base = self.manifest_path.parent().unwrap_or(Path::new("")).to_path_buf();
        let path = normalize(&base.join(text(row, "file")));
        if !path.starts_with(&base) {
            return Err("Replay frame path escapes frozen corpus".into());
        }
        let source = text(row, "source");
        self.position += 1;
        let acquired_at = (self.clock)();
        self.last_acquired = Some(acquired_at);
        Ok(Some(FrameSample { path, acquisition_sequence: self.position as u64, session_epoch: self.epoch, layout: self.layout.clone(),
                              acquired_at, source_id: source, window_id: "saved:replay".into() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_compares_digit_runs_as_numbers() {
        let mut names = vec!["frame-10.png", "frame-9.png", "frame-009b.png", "frame-09.png", "Frame-1.png", "frame-.png", "frame-2x10", "frame-2x9"];
        names.sort_by_key(|n| natural(n));
        // Python: sorted(names, key=_source_order's natural tuple).
        assert_eq!(names, ["Frame-1.png", "frame-2x9", "frame-2x10", "frame-9.png", "frame-09.png", "frame-009b.png", "frame-10.png", "frame-.png"]);
    }
}
