//! When a run fails, Wingman hands it to Claude Code (`escalate.py`).
//!
//! The user (2026-11-26): "when it fails it should ask Claude code by itself ... wingman will
//! defer to someone smarter when it can't solve stuff." Each hand-over is a named background
//! session (`claude --bg`, the user's own sign-in) started in the repo, so it follows CLAUDE.md,
//! the project memory and auto mode's checks. It investigates, fixes Wingman, and may start the
//! routine again. `claude agents` lists these sessions, and `claude attach <id>` opens one.
//!
//! Every run handed over first opens an incident (incidents.rs). While a Claude Code operator
//! session waits on `wingman incidents --wait`, the incident is left to it and no session starts.
//!
//! Never handed over: a stop by the user, and endings by threat or death (no code fixes
//! an overrun sector, and a restart there loses the ship). A cooldown per routine and a daily
//! count keep a fail-fix-restart-fail loop from running on. While one hand-over is still
//! working, the next failure waits for the next one.
//!
//! Deviations: the repo is found at run time (`repo::root`; Python: this file's parents[3]); the
//! home folder is `USERPROFILE` (Python's `Path.home()` on Windows). The prompt names the Wingman
//! CLI as the dashboard binary's `wingman` subcommand (Python: `python -m bsgo_offline.wingman` run
//! from tools/offline-bot with PYTHONPATH=.).

use crate::event_log;
use crate::exception::Exception;
use crate::pyjson::{self, py_str};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const ROUTINES: [&str; 7] = ["auto_mine", "spectris_farm", "npc_fight", "scan_field", "travel", "fly_to", "ship_change"];
pub const DANGER: [&str; 7] = ["hostile_near", "colonials_nearby", "under_attack", "hull_lost", "hull_below_half", "retreat", "destroyed"];
/// Endings that did what was asked: travel and ship change end by themselves when done. Live 2026-11-27
/// a travel's "arrived" reached the hand-over, skipped only because another hand-over looked busy.
/// "docked": a ship change asked only to dock (live 2026-12-25 each field reset opened an incident).
pub const DONE: [&str; 6] = ["arrived", "at_spot", "ship_changed", "ship_changed_docked", "ship_already", "docked"];
/// `claude agents` states of a session that is no longer working: live 2026-11-26/27 a hand-over that had
/// reported and committed at 16:18 stayed "busy"/"blocked" over its leftover background shell, and every
/// failure for the next 30 hours was skipped as previous_hand_over_still_working.
pub const IDLE_STATES: [&str; 2] = ["done", "blocked"];
pub const PER_DAY: i64 = 6;
pub const COOLDOWN: f64 = 15.0 * 60.0;
pub const NAME: &str = "Wingman: ";

pub fn claude() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".local").join("bin").join("claude.exe")
}

pub fn repo() -> PathBuf {
    crate::repo::root()
}

pub type Launch = Box<dyn Fn(&[String], &Path) -> Result<String, Exception> + Send + Sync>;
pub type Running = Box<dyn Fn() -> bool + Send + Sync>;
pub type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

/// `handle(end)` with the controller's run_ended detail; `launch(command, cwd)` starts the session.
pub struct Escalation {
    pub path: PathBuf,
    clock: Clock,
    pub claude: PathBuf,
    launch: Option<Launch>,
    running: Option<Running>,
    /// Beside the state file.
    pub incidents: crate::incidents::Incidents,
}

fn wall_clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `datetime.fromtimestamp(at).date().isoformat()`: the local date.
fn local_date(at: f64) -> String {
    use chrono::TimeZone;
    let seconds = at.floor() as i64;
    chrono::Local.timestamp_opt(seconds, 0).single().map_or(String::new(), |t| t.format("%Y-%m-%d").to_string())
}

fn text(value: Option<&Value>) -> Option<String> {
    value.filter(|v| crate::manual_assist::truthy(Some(v))).map(py_str)
}

impl Escalation {
    pub fn new(state_path: impl Into<PathBuf>, launch: Option<Launch>, running: Option<Running>, clock: Option<Clock>,
               claude_path: Option<PathBuf>) -> Self {
        let path: PathBuf = state_path.into();
        let incidents = crate::incidents::Incidents::new(path.with_file_name("incidents.json"), None);
        Escalation { path, clock: clock.unwrap_or_else(|| Box::new(wall_clock)),
                     claude: claude_path.unwrap_or_else(claude), launch, running, incidents }
    }

    /// The switch and the counters live in one small JSON file next to the runs.
    pub fn state(&self) -> Map<String, Value> {
        let data: Map<String, Value> = std::fs::read_to_string(&self.path).ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mut state = Map::new();
        state.insert("enabled".into(), data.get("enabled").cloned().unwrap_or(json!(true)));
        state.insert("day".into(), data.get("day").cloned().unwrap_or(Value::Null));
        state.insert("count".into(), data.get("count").cloned().unwrap_or(json!(0)));
        state.insert("last".into(), data.get("last").cloned().unwrap_or(json!({})));
        state.insert("sessions".into(), data.get("sessions").cloned().unwrap_or(json!([])));
        state
    }

    fn save(&self, data: &Map<String, Value>) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let options = pyjson::Options { ensure_ascii: true, allow_nan: true, indent: Some(1) };
        let _ = std::fs::write(&self.path, pyjson::dumps(&Value::Object(data.clone()), options).unwrap_or_default());
    }

    pub fn set_enabled(&self, on: bool) -> Map<String, Value> {
        let mut data = self.state();
        data.insert("enabled".into(), json!(on));
        self.save(&data);
        data
    }

    /// `(true, None)` to hand the run over, else `(false, why not)`.
    pub fn decide(&self, end: &Value) -> (bool, Option<&'static str>) {
        if let Err(why) = self.needs_help(end) {
            return (false, Some(why));
        }
        self.may_start(end)
    }

    /// Whether the run's end is one to help with (an incident): not off, not the user's stop, not
    /// finished, not a threat or death, not one Wingman resumes by itself.
    pub fn needs_help(&self, end: &Value) -> Result<(), &'static str> {
        let data = self.state();
        let cause = text(end.get("cause")).or_else(|| text(end.get("reason"))).unwrap_or_default();
        // The routine's own reason counts too: live 2026-11-30 a ship lost to a yellow NPC ended
        // with cause navigation_stop_not_observed and routine reason hull_below_half, and was handed over.
        let said = ["cause", "reason", "routine_reason"].iter().map(|n| text(end.get(*n)).unwrap_or_default())
            .collect::<Vec<_>>().join(" ");
        if !crate::manual_assist::truthy(data.get("enabled")) {
            return Err("off");
        }
        let routine = end.get("routine").and_then(Value::as_str);
        let Some(routine) = routine.filter(|r| ROUTINES.contains(r)) else { return Err("routine_not_handed_over") };
        if end.get("stop") != Some(&json!("auto")) {
            return Err("stopped_by_user");
        }
        if DONE.contains(&cause.as_str()) {
            return Err("finished");
        }
        if DANGER.iter().any(|word| said.contains(word)) {
            return Err("threat_or_death");
        }
        // Brought forward and started again by the controller.
        if crate::manual_assist::RESUMABLE.contains(&routine) && event_log::interrupted(Some(&cause)) {
            return Err("resumed_by_wingman");
        }
        Ok(())
    }

    /// Whether a new session may start now: the daily count, the routine's cooldown, and no
    /// earlier hand-over still at work.
    fn may_start(&self, end: &Value) -> (bool, Option<&'static str>) {
        let data = self.state();
        let routine = end.get("routine").and_then(Value::as_str).unwrap_or_default();
        let today = local_date((self.clock)());
        if data["day"] == json!(today) && data["count"].as_f64().is_some_and(|c| c >= PER_DAY as f64) {
            return (false, Some("daily_limit"));
        }
        let last = data["last"].get(routine).and_then(Value::as_f64).unwrap_or(0.0);
        if (self.clock)() - last < COOLDOWN {
            return (false, Some("cooldown"));
        }
        let running = match &self.running {
            Some(running) => running(),
            None => self.default_running(),
        };
        if running {
            return (false, Some("previous_hand_over_still_working"));
        }
        (true, None)
    }

    pub fn handle(&self, end: &Value) -> Value {
        let run_id = end.get("run_id").and_then(Value::as_str);
        let routine = end.get("routine").cloned().unwrap_or(Value::Null);
        if let Err(why) = self.needs_help(end) {
            event_log::emit("escalation", "skipped", run_id, json!({"routine": routine, "why": why}));
            return json!({"started": false, "why": why});
        }
        let incident = self.incidents.open(end);
        let id = py_str(&incident["id"]);
        if self.incidents.operator_attached() {
            event_log::emit("escalation", "operator_notified", run_id, json!({"routine": routine, "incident": id}));
            return json!({"started": false, "why": "operator_attached", "incident": id});
        }
        let (go, why) = self.may_start(end);
        if !go {
            event_log::emit("escalation", "skipped", run_id, json!({"routine": routine, "why": why}));
            return json!({"started": false, "why": why});
        }
        let now = (self.clock)();
        let said = text(end.get("cause")).or_else(|| text(end.get("reason"))).unwrap_or_else(|| "failed".into());
        let name: String = format!("{NAME}{} {said}", py_str(&routine)).chars().take(80).collect();
        let command: Vec<String> = vec![self.claude.display().to_string(), "--bg".into(), "--name".into(), name.clone(),
                                        "--permission-mode".into(), "auto".into(), prompt(end, &id)];
        let launched = match &self.launch {
            Some(launch) => launch(&command, &repo()),
            None => launch_session(&command, &repo()),
        };
        let output = match launched {
            Ok(output) => output,
            Err(exc) => {
                event_log::emit("escalation", "failed", run_id, json!({"routine": routine, "error": exc.described()}));
                return json!({"started": false, "why": "launch_failed"});
            }
        };
        let mut data = self.state();
        let today = local_date(now);
        let count = if data["day"] == json!(today) { data["count"].as_i64().unwrap_or(0) } else { 0 } + 1;
        data.insert("count".into(), json!(count));
        data.insert("day".into(), json!(today));
        if let Some(last) = data.get_mut("last").and_then(Value::as_object_mut) {
            last.insert(py_str(&routine), pyjson::float(now));
        }
        let tail: String = { let chars: Vec<char> = output.chars().collect(); chars[chars.len().saturating_sub(400)..].iter().collect() };
        let mut sessions = data["sessions"].as_array().cloned().unwrap_or_default();
        sessions.push(json!({"at": pyjson::float(now), "name": name, "run_id": end.get("run_id").cloned().unwrap_or(Value::Null),
                             "output": tail}));
        let keep = sessions.len().saturating_sub(20);
        data.insert("sessions".into(), Value::Array(sessions.split_off(keep)));
        self.save(&data);
        event_log::emit("escalation", "started", run_id, json!({"routine": routine, "name": name}));
        json!({"started": true, "name": name, "incident": id})
    }

    /// Whether a hand-over session is still working (`claude agents --json`).
    fn default_running(&self) -> bool {
        let command = [self.claude.display().to_string(), "agents".into(), "--json".into()];
        let Ok((_, stdout, _)) = run(&command, None, 60.0) else { return false };
        let text = if stdout.is_empty() { "[]".to_string() } else { stdout };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(rows)) => working(&rows),
            _ => false,
        }
    }
}

/// Run `command`, its output read as UTF-8 (undecodable bytes replaced), killed after `timeout` s.
fn run(command: &[String], cwd: Option<&Path>, timeout: f64) -> Result<(i32, String, String), Exception> {
    let mut process = Command::new(&command[0]);
    process.args(&command[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = process.spawn().map_err(|e| Exception::new("FileNotFoundError", e.to_string()))?;
    let drain = |stream: Option<Box<dyn Read + Send>>| std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| Exception::new("OSError", e.to_string()))? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Exception::new("TimeoutExpired", format!("Command '{command:?}' timed out after {timeout} seconds")));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok((status.code().unwrap_or(-1), out.join().unwrap_or_default(), err.join().unwrap_or_default()))
}

/// `Escalation._launch`: start the session; its stdout, or an error naming why it failed.
pub fn launch_session(command: &[String], cwd: &Path) -> Result<String, Exception> {
    let (code, stdout, stderr) = run(command, Some(cwd), 120.0)?;
    if code != 0 {
        let said = if stderr.is_empty() { stdout } else { stderr };
        let said: Vec<char> = said.trim().chars().collect();
        let tail: String = said[said.len().saturating_sub(300)..].iter().collect();
        return Err(Exception::runtime(if tail.is_empty() { format!("exit {code}") } else { tail }));
    }
    Ok(stdout)
}

/// Whether one of `claude agents --json`'s rows is a hand-over still at work.
pub fn working(rows: &[Value]) -> bool {
    rows.iter().any(|row| {
        let name = text(row.get("name")).unwrap_or_default();
        let state = row.get("state").and_then(Value::as_str);
        name.starts_with(NAME) && row.get("status") == Some(&json!("busy")) && !state.is_some_and(|s| IDLE_STATES.contains(&s))
    })
}

pub fn prompt(end: &Value, incident: &str) -> String {
    let field = |name: &str| py_str(end.get(name).unwrap_or(&Value::Null));
    let routine = field("routine");
    let run = text(end.get("run_id")).unwrap_or_else(|| "?".into());
    let wingman = format!("& \"{}\" wingman", crate::repo::dashboard_exe().display());
    let (cause, reason, error) = (field("cause"), field("routine_reason"), field("error"));
    format!("Wingman, the BSGO bot in tools/offline-bot, ended a run on its own and handed it to you. \
The user is away and asked for this hand-over; do not wait for answers.

Routine: {routine}. Run: {run}. Cause: {cause}. Routine reason: {reason}. \
Error: {error}. Incident: {incident}.
First claim it: {wingman} incident claim {incident} (unclaimed, it expires 3 minutes after the run ended). \
When done: {wingman} incident resolve {incident} --note \"the cause and what you did\".
Wingman commands (PowerShell): {wingman} log --why --run {run}; \
{wingman} status; {wingman} shot <png>; {wingman} start {routine} ...; {wingman} ship stop

1. Find why it failed: the event log above, the run's folder (status.json, timeline.jsonl, trace), and a fresh shot of the game.
2. If Wingman's code is at fault, fix it with a test, commit it (never push), and restart the dashboard \
(tools/offline-bot/restart-dashboard.ps1).
3. If the game is in a state Wingman's own commands can put right (a map or dialog left open, the HUD's UI Scale, \
which is 150% for mining), put it right.
4. Start {routine} again with the same options only when you believe it will now work and the area is safe. \
Never when hostiles are near or the ship was attacked or destroyed, and never more than once.
5. End with a short report: the cause, what you changed (commits), and whether you started it again and why.
Follow CLAUDE.md and the project memory.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const DAY: f64 = 1795700000.0; // 2026-11-26, local noon-ish

    fn failure(routine: &str, cause: &str, stop: &str) -> Value {
        json!({"routine": routine, "stop": stop, "cause": cause, "run_id": "manual-assist-abc123",
               "routine_reason": "no_rocks_in_view", "error": null})
    }

    fn mine() -> Value {
        failure("auto_mine", "ValueError: assessed_native_stopped_view_required", "auto")
    }

    type Calls = Arc<Mutex<Vec<(Vec<String>, PathBuf)>>>;

    struct Hand {
        hand: Escalation,
        now: Arc<Mutex<f64>>,
        calls: Calls,
        _scratch: Scratch,
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn hand(running: bool, fail: bool) -> Hand {
        let scratch = Scratch(std::env::temp_dir().join(format!("bsgo-escalate-{}", uuid::Uuid::new_v4().simple())));
        let (now, calls) = (Arc::new(Mutex::new(DAY)), Arc::new(Mutex::new(Vec::new())));
        let (clock, seen) = (now.clone(), calls.clone());
        let launch: Launch = Box::new(move |command: &[String], cwd: &Path| {
            if fail {
                return Err(Exception::runtime("not signed in"));
            }
            seen.lock().unwrap().push((command.to_vec(), cwd.to_path_buf()));
            Ok("backgrounded \u{b7} 04e518e0".into())
        });
        let hand = Escalation::new(scratch.0.join("claude-hand-over.json"), Some(launch), Some(Box::new(move || running)),
                                   Some(Box::new(move || *clock.lock().unwrap())), Some(PathBuf::from("claude.exe")));
        Hand { hand, now, calls, _scratch: scratch }
    }

    fn advance(hand: &Hand, seconds: f64) {
        *hand.now.lock().unwrap() += seconds;
    }

    #[test]
    fn a_run_wingman_ended_itself_starts_one_named_background_session() {
        let h = hand(false, false);
        let out = h.hand.handle(&mine());
        assert_eq!(out["started"], json!(true));
        let calls = h.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (command, cwd) = &calls[0];
        assert_eq!(cwd, &repo());
        assert_eq!(command[..6], ["claude.exe", "--bg", "--name", out["name"].as_str().unwrap(), "--permission-mode", "auto"]);
        assert!(out["name"].as_str().unwrap().starts_with("Wingman: auto_mine ValueError"));
        let prompt = command.last().unwrap();
        for needed in ["manual-assist-abc123", "auto_mine", "never push", "log --why --run manual-assist-abc123",
                       "Never when hostiles are near"] {
            assert!(prompt.contains(needed), "{needed}");
        }
        assert_eq!(h.hand.state()["count"], json!(1));
        assert_eq!(h.hand.state()["sessions"][0]["output"], json!("backgrounded \u{b7} 04e518e0"));
    }

    #[test]
    fn user_stops_threats_and_other_routines_are_not_handed_over() {
        let h = hand(false, false);
        for (why, end) in [("stopped_by_user", failure("auto_mine", "F8", "manual")),
                           ("threat_or_death", failure("fly_to", "colonials_nearby", "auto")),
                           ("threat_or_death", failure("spectris_farm", "colonials_nearby", "auto")),
                           ("threat_or_death", failure("auto_mine", "hostile_near: yellow enemy at 1400 m", "auto")),
                           ("routine_not_handed_over", failure("scan_selected", "ValueError: x", "auto"))] {
            assert_eq!(h.hand.handle(&end), json!({"started": false, "why": why}));
        }
        assert_eq!(h.hand.handle(&failure("auto_mine", "hull_lost", "auto"))["why"], json!("threat_or_death"));
        assert_eq!(h.hand.handle(&failure("auto_mine",
            "RuntimeError: hull_below_half: mining_select_not_delivered: skipped_dependency", "auto"))["why"], json!("threat_or_death"));
        // Live 2026-11-30: a ship lost mid-retreat ended with this cause and the routine's own reason.
        let mut lost = failure("auto_mine", "navigation_stop_not_observed", "auto");
        lost["routine_reason"] = json!("hull_below_half");
        assert_eq!(h.hand.handle(&lost)["why"], json!("threat_or_death"));
        lost["routine_reason"] = json!("destroyed");
        assert_eq!(h.hand.handle(&lost)["why"], json!("threat_or_death"));
        assert!(h.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_routine_is_handed_over_again_only_after_the_cooldown() {
        let h = hand(false, false);
        assert_eq!(h.hand.handle(&mine())["started"], json!(true));
        advance(&h, COOLDOWN - 1.0);
        assert_eq!(h.hand.handle(&mine())["why"], json!("cooldown"));
        let farm = failure("spectris_farm", "ValueError: assessed_native_stopped_view_required", "auto");
        assert_eq!(h.hand.handle(&farm)["started"], json!(true), "another routine has its own");
        advance(&h, 2.0);
        assert_eq!(h.hand.handle(&mine())["started"], json!(true));
    }

    #[test]
    fn at_most_the_daily_count_then_again_the_next_day() {
        let h = hand(false, false);
        for _ in 0..PER_DAY {
            assert_eq!(h.hand.handle(&mine())["started"], json!(true));
            advance(&h, COOLDOWN);
        }
        assert_eq!(h.hand.handle(&mine())["why"], json!("daily_limit"));
        advance(&h, 24.0 * 3600.0);
        assert_eq!(h.hand.handle(&mine())["started"], json!(true));
        assert_eq!(h.hand.state()["count"], json!(1));
    }

    #[test]
    fn off_a_session_still_working_and_a_failed_launch_start_nothing() {
        let h = hand(false, false);
        h.hand.set_enabled(false);
        assert_eq!(h.hand.handle(&mine())["why"], json!("off"));
        h.hand.set_enabled(true);
        assert_eq!(h.hand.handle(&mine())["started"], json!(true));
        assert_eq!(hand(true, false).hand.handle(&mine())["why"], json!("previous_hand_over_still_working"));
        let failing = hand(false, true);
        assert_eq!(failing.hand.handle(&mine())["why"], json!("launch_failed"));
        assert_eq!(failing.hand.state()["count"], json!(0), "a launch that failed is not counted");
    }

    #[test]
    fn the_sessions_utf8_output_is_kept_as_written() {
        // Live: claude.exe's "backgrounded · 95d768fb" was stored as "backgrounded Â· 95d768fb".
        let file = std::env::temp_dir().join(format!("bsgo-escalate-{}.txt", uuid::Uuid::new_v4().simple()));
        std::fs::write(&file, "backgrounded \u{b7} 95d768fb za\u{17c}\u{f3}\u{142}\u{107}".as_bytes()).unwrap();
        let out = launch_session(&["cmd".into(), "/c".into(), "type".into(), file.display().to_string()], &repo());
        let _ = std::fs::remove_file(&file);
        assert_eq!(out.unwrap(), "backgrounded \u{b7} 95d768fb za\u{17c}\u{f3}\u{142}\u{107}");
        let failed = launch_session(&["cmd".into(), "/c".into(), "exit 3".into()], &repo()).unwrap_err();
        assert_eq!((failed.kind.as_str(), failed.message.as_str()), ("RuntimeError", "exit 3"));
    }

    #[test]
    fn a_hand_over_left_blocked_after_its_report_does_not_hold_the_next_one() {
        // `claude agents --json` rows, live 2026-11-27: the hand-over reported at 16:18 the day
        // before and still showed busy/blocked over a leftover shell 30 hours later.
        let left = json!({"pid": 68032, "id": "995b778e", "kind": "background", "status": "busy", "state": "blocked",
                          "name": "Wingman: auto_mine RuntimeError: mining_select_not_delivered: skipped_dependency"});
        let other = json!({"pid": 70120, "kind": "interactive", "status": "busy", "name": "bsgo-f0"});
        let with = |changes: Value| { let mut row = left.clone(); for (k, v) in changes.as_object().unwrap() { row[k] = v.clone(); } row };
        assert!(!working(&[left.clone(), other.clone()]));
        assert!(!working(&[with(json!({"state": "done"}))]));
        assert!(!working(&[with(json!({"status": "idle", "state": null}))]));
        assert!(working(&[with(json!({"state": "working"})), other]));
        let mut stateless = left.clone();
        stateless.as_object_mut().unwrap().remove("state");
        assert!(working(&[stateless]));
        assert!(!working(&[]));
    }

    #[test]
    fn a_travel_or_ship_change_that_did_its_job_is_not_handed_over() {
        for (routine, cause) in [("travel", "arrived"), ("fly_to", "at_spot"), ("ship_change", "ship_changed"),
                                 ("ship_change", "ship_changed_docked"), ("ship_change", "ship_already"),
                                ("ship_change", "docked")] {
            let h = hand(false, false);
            assert_eq!(h.hand.handle(&failure(routine, cause, "auto"))["why"], json!("finished"));
            assert!(h.calls.lock().unwrap().is_empty());
        }
        assert_eq!(hand(false, false).hand.handle(&failure("travel", "no_route", "auto"))["started"], json!(true));
    }

    #[test]
    fn with_an_operator_attached_the_run_opens_an_incident_for_it_and_starts_no_session() {
        let h = hand(false, false);
        h.hand.incidents.beat();
        let out = h.hand.handle(&mine());
        assert_eq!((&out["started"], &out["why"]), (&json!(false), &json!("operator_attached")));
        assert!(h.calls.lock().unwrap().is_empty());
        let open = h.hand.incidents.next_open().expect("an open incident");
        assert_eq!((&open["id"], &open["routine"], &open["run_id"]), (&out["incident"], &json!("auto_mine"), &json!("manual-assist-abc123")));
    }

    #[test]
    fn with_no_operator_the_session_started_is_told_its_incident() {
        let h = hand(false, false);
        let out = h.hand.handle(&mine());
        assert_eq!(out["started"], json!(true));
        let id = out["incident"].as_str().unwrap().to_string();
        let calls = h.calls.lock().unwrap();
        assert!(calls[0].0.last().unwrap().contains(&format!("wingman incident claim {id}")));
    }

    #[test]
    fn a_stop_by_the_user_opens_no_incident() {
        let h = hand(false, false);
        h.hand.incidents.beat();
        assert_eq!(h.hand.handle(&failure("auto_mine", "cancel_requested", "manual"))["why"], json!("stopped_by_user"));
        assert!(h.hand.incidents.list(10).is_empty());
    }

    #[test]
    fn the_prompt_names_the_run_its_cause_and_how_to_claim_and_resolve_its_incident() {
        let exe = crate::repo::dashboard_exe().display().to_string();
        let text = prompt(&mine(), "inc-1a2b3c4d");
        for part in ["Routine: auto_mine.", "Run: manual-assist-abc123.", "Cause: ValueError: assessed_native_stopped_view_required.",
                     "Incident: inc-1a2b3c4d.", &format!("& \"{exe}\" wingman incident claim inc-1a2b3c4d"),
                     "wingman incident resolve inc-1a2b3c4d --note", "wingman ship stop", "never more than once"] {
            assert!(text.contains(part), "{part:?} missing from: {text}");
        }
    }
}
