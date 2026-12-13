//! Incidents: a run Wingman ended by itself waits for help instead of only shutting down.
//!
//! The user (2026-12-13): "I want to start stuff from wingman, and then if needed wingman can ask
//! LLM to help sort out current issues instead of shutting down." When a run ends by itself (not a
//! stop by the user, a threat or death, or a finished job; the hand-over's own rules), Wingman opens
//! an incident here. A Claude Code operator session waiting on `wingman incidents --wait` wakes,
//! claims it, looks (status, shot, log), acts (start the routine again, stop the ship, fix the code
//! and restart the dashboard), and resolves it. An open incident nobody claims for `ANSWER_WITHIN`
//! seconds expires: the run stays ended, with the ship stopped, as before.
//!
//! The waiter's poll is the operator's heartbeat: while one beat within `ATTACHED_FOR` seconds,
//! Wingman leaves the incident to it; with none it starts a background Claude session (escalate).
//!
//! One small JSON file next to the event log, shared by the dashboard and the CLI (so it works with
//! the dashboard down); writes take a lock file.

use crate::pyjson::{self, py_str};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Seconds an open incident waits to be claimed.
pub const ANSWER_WITHIN: f64 = 180.0;
/// Seconds since the last waiter poll during which an operator counts as attached.
pub const ATTACHED_FOR: f64 = 90.0;
/// Incidents kept in the file.
pub const KEEP: usize = 50;

pub type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

pub struct Incidents {
    pub path: PathBuf,
    clock: Clock,
}

fn wall_clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Removes the lock file when dropped.
struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Incidents {
    pub fn new(path: impl Into<PathBuf>, clock: Option<Clock>) -> Self {
        Incidents { path: path.into(), clock: clock.unwrap_or_else(|| Box::new(wall_clock)) }
    }

    /// The file beside the dashboard's event log.
    pub fn standard() -> Self {
        Incidents::new(crate::wingman::listener().with_file_name("incidents.json"), None)
    }

    fn lock(&self) -> Lock {
        let path = self.path.with_extension("lock");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        for _ in 0..200 {
            if std::fs::OpenOptions::new().write(true).create_new(true).open(&path).is_ok() {
                return Lock(path);
            }
            // A writer that died leaves its lock: take it over after 10 s.
            let stale = std::fs::metadata(&path).and_then(|m| m.modified()).ok()
                .and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(10));
            if stale {
                let _ = std::fs::remove_file(&path);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Lock(path)
    }

    fn read(&self) -> Map<String, Value> {
        let data = std::fs::read_to_string(&self.path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mut out = Map::new();
        out.insert("incidents".into(), data.get("incidents").filter(|v| v.is_array()).cloned().unwrap_or(json!([])));
        out.insert("operator".into(), data.get("operator").cloned().unwrap_or(Value::Null));
        out
    }

    fn write(&self, data: &Map<String, Value>) {
        let options = pyjson::Options { ensure_ascii: false, allow_nan: false, indent: Some(1) };
        let text = pyjson::dumps(&Value::Object(data.clone()), options).unwrap_or_default();
        let temporary = self.path.with_extension("tmp");
        if std::fs::write(&temporary, text).is_ok() {
            let _ = std::fs::rename(&temporary, &self.path);
        }
    }

    /// An incident as shown: an open one past its deadline reads "expired".
    fn shown(&self, incident: &Value) -> Value {
        let mut incident = incident.clone();
        let late = incident["deadline"].as_f64().is_some_and(|d| (self.clock)() > d);
        if incident["state"] == json!("open") && late {
            incident["state"] = json!("expired");
        }
        incident
    }

    /// Open an incident for a run's end detail (the controller's run_ended row); returns it.
    pub fn open(&self, end: &Value) -> Value {
        let _lock = self.lock();
        let mut data = self.read();
        let now = (self.clock)();
        let field = |name: &str| end.get(name).cloned().unwrap_or(Value::Null);
        let id = format!("inc-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let incident = json!({"id": id, "state": "open", "at": pyjson::float(now), "deadline": pyjson::float(now + ANSWER_WITHIN),
            "routine": field("routine"), "run_id": field("run_id"), "cause": field("cause"), "reason": field("reason"),
            "routine_reason": field("routine_reason"), "error": field("error"), "options": field("options"),
            "claimed_at": null, "resolved_at": null, "note": null});
        let mut list = data["incidents"].as_array().cloned().unwrap_or_default();
        list.push(incident.clone());
        let keep = list.len().saturating_sub(KEEP);
        data.insert("incidents".into(), Value::Array(list.split_off(keep)));
        self.write(&data);
        crate::event_log::emit("incident", "opened", end.get("run_id").and_then(Value::as_str),
                               json!({"id": id, "routine": field("routine"), "cause": field("cause")}));
        incident
    }

    /// The newest `last` incidents, oldest first.
    pub fn list(&self, last: usize) -> Vec<Value> {
        let list = self.read()["incidents"].as_array().cloned().unwrap_or_default();
        list[list.len().saturating_sub(last)..].iter().map(|i| self.shown(i)).collect()
    }

    /// The oldest incident still open and in time, if any.
    pub fn next_open(&self) -> Option<Value> {
        self.list(KEEP).into_iter().find(|i| i["state"] == json!("open"))
    }

    fn change(&self, id: &str, from: &[&str], to: &str, stamp: &str, note: Option<&str>) -> Result<Value, String> {
        let _lock = self.lock();
        let mut data = self.read();
        let now = (self.clock)();
        let mut list = data["incidents"].as_array().cloned().unwrap_or_default();
        let Some(index) = list.iter().position(|i| i["id"] == json!(id)) else { return Err(format!("no incident {id}")) };
        let state = py_str(&self.shown(&list[index])["state"]);
        if !from.contains(&state.as_str()) {
            return Err(format!("incident {id} is {state}"));
        }
        list[index]["state"] = json!(to);
        list[index][stamp] = pyjson::float(now);
        if let Some(note) = note {
            list[index]["note"] = json!(note);
        }
        let changed = list[index].clone();
        data.insert("incidents".into(), Value::Array(list));
        self.write(&data);
        crate::event_log::emit("incident", to, changed["run_id"].as_str(), json!({"id": id, "note": note}));
        Ok(changed)
    }

    /// Take an open incident in hand; a claimed one no longer expires.
    pub fn claim(&self, id: &str) -> Result<Value, String> {
        self.change(id, &["open"], "claimed", "claimed_at", None)
    }

    /// Close an open or claimed incident with what was done.
    pub fn resolve(&self, id: &str, note: &str) -> Result<Value, String> {
        self.change(id, &["open", "claimed"], "resolved", "resolved_at", Some(note))
    }

    /// The waiter's poll: an operator is attached.
    pub fn beat(&self) {
        let _lock = self.lock();
        let mut data = self.read();
        data.insert("operator".into(), json!({"at": pyjson::float((self.clock)()), "pid": std::process::id()}));
        self.write(&data);
    }

    pub fn operator_attached(&self) -> bool {
        self.read()["operator"]["at"].as_f64().is_some_and(|at| (self.clock)() - at < ATTACHED_FOR)
    }

    /// Wait for an open incident, beating every `every` seconds; None after `timeout` seconds.
    pub fn wait(&self, timeout: Option<f64>, every: f64) -> Option<Value> {
        let until = timeout.map(|t| (self.clock)() + t);
        loop {
            self.beat();
            if let Some(incident) = self.next_open() {
                return Some(incident);
            }
            if until.is_some_and(|u| (self.clock)() >= u) {
                return None;
            }
            std::thread::sleep(Duration::from_secs_f64(every));
        }
    }

    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }
}
