//! Manual mission ownership with one asynchronous, temporary input lease (`manual_assist.py`).
//!
//! Deviations, all forced by static types:
//! - The runner is the `Runner` trait: `run` is Python's `runner(name, **kwargs)`, `supports(name)`
//!   its `supports_<name>` attributes, `has(method)` whether it has `close_map`, `stop_movement` or
//!   `bring_game_forward`.
//! - Readings (`target_reading`, `scan_scene_reading`) are JSON maps in Python's key order;
//!   `target_reading` returns `Err(reason)` for Python's `(None, reason)`.
//! - Callbacks that raised in Python return `Err(Exception)`. `start_action`, `close_map` and
//!   `stop_movement` return `Err` where Python's raised out of the call.
//! - A runner's result whose `shutdown` is not an object counts as an empty one (Python raised
//!   inside its `finally` and left the job owned).

use crate::event_log;
use crate::exception::Exception;
use crate::input::ActionRecord;
use crate::pyjson::{self, float};
use crate::selected_scan_toggle::{ScanToggleDecision, SelectedScanToggle};
use crate::state::Snapshot;
use crate::stationary_scan::{py_eq, stationary_scan_values};
use crate::sync::Event;
use crate::tracking::{SelectionTrack, portrait};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub type Reading = Map<String, Value>;

/// Routine name -> (kind, input scope).
pub const ROUTINES: [(&str, (&str, &str)); 13] = [
    ("scan_nearby_unscanned", ("toggle", "selection_and_scanner")),
    ("auto_scan_selected", ("toggle", "scanner")),
    ("scan_selected", ("once", "scanner")),
    ("approach_current_target", ("once", "navigation")),
    // Experimental: squad-target/G loop gated on the target card; see npc_fight.
    ("npc_fight", ("toggle", "targeting_and_weapons")),
    // Scan this view, move a little, repeat; see field_scan.
    ("scan_field", ("toggle", "selection_scanner_and_navigation")),
    // Mine scanned asteroids of the chosen resources; see mining.
    ("auto_mine", ("toggle", "selection_navigation_and_weapons")),
    // Rocket two parked-beside platforms, then small drones; see spectris_farm.
    ("spectris_farm", ("toggle", "targeting_and_weapons")),
    // Beacon jump in the own sector, dock, command another ship, undock; see ship_change.
    ("ship_change", ("toggle", "navigation_and_station")),
    // Galaxy-map jumps to a named sector, hop by hop; see travel.
    ("travel", ("toggle", "navigation")),
    // Fly to a farm spot by the sector map's coordinates; see fly_to.
    ("fly_to", ("toggle", "navigation")),
    // A scripted look at a screen: clicks and keys, a frame after each; see ui_probe.
    ("ui_probe", ("toggle", "station")),
    // Docked gear changes in the Item Shop (install / uninstall by drag); see gear.
    ("gear_change", ("toggle", "station")),
];

fn routines() -> impl Iterator<Item = (&'static str, (&'static str, &'static str))> {
    ROUTINES.into_iter()
}

fn routine(name: &str) -> Option<(&'static str, &'static str)> {
    routines().find(|(n, _)| *n == name).map(|(_, kind)| kind)
}

/// Scanning and mining run while the hull regenerates; below half they stop.
pub const HULL_FLOOR: f64 = 0.5;

pub fn hull_ok(current: f64, maximum: f64) -> bool {
    0.0 < current && current <= maximum && current >= HULL_FLOOR * maximum
}

/// Routines armed with no scene token: they read their own images; ownership and focus still gate them.
pub const TOKENLESS: [&str; 8] = ["npc_fight", "spectris_farm", "ship_change", "travel", "fly_to", "auto_mine", "ui_probe", "gear_change"];
/// Routines armed by a still-scene token rather than a selected target.
pub const VISIBLE_SCANS: [&str; 2] = ["scan_nearby_unscanned", "scan_field"];

/// Why the runner cannot run `name`. Scans and Auto-mine read the HUD only at 2560 x 1440 or a larger
/// 16:9 client (live 2026-12-08 the game windowed at 2329x1231 showed only "Auto mine not available",
/// with nothing saying the window size was the cause or that Fit game window cures it).
pub fn unsupported(runner_attached: bool, name: &str) -> String {
    if runner_attached && (VISIBLE_SCANS.contains(&name) || name == "auto_mine") {
        return "game_window_must_be_2560x1440".into();
    }
    if VISIBLE_SCANS.contains(&name) { "nearby_target_discovery_not_available".into() } else { format!("{name}_not_available") }
}

/// The Cylon home sector, where a run jumps from a destroyed outpost.
pub const HOME: &str = "47 TARTALON";
/// Repeatable loops that may start again after a Windows interruption (a half-done gear change,
/// ship change or jump may not: it restarts from a state it did not expect).
pub const RESUMABLE: [&str; 3] = ["auto_mine", "npc_fight", "spectris_farm"];
pub const RESUME_LIMIT: usize = 3;
pub const RESUME_WINDOW: f64 = 30.0 * 60.0;
pub const NAVIGATION_ROUTINES: [&str; 3] = ["approach_current_target", "scan_field", "auto_mine"];
pub const MINING_RESOURCES: [&str; 3] = ["Tylium", "Water", "Titanium"];
pub const FARM_TARGETS: [&str; 2] = ["Platforms", "Drones"];
pub const TARGET_FIELDS: [&str; 8] = ["speed", "distance", "asteroid_selected", "target_identity",
    "target_portrait", "target_max_hp", "hull_current", "hull_max"];

/// Python truthiness of a JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn number(value: &Value) -> Option<f64> {
    if value.is_number() { value.as_f64() } else { None }
}

fn is_int(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

fn fresh_now(snapshot: &Snapshot, now: f64) -> bool {
    0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 2.0
}

/// Read a fresh stopped, full-hull scene; target verification is separate.
pub fn scan_scene_reading(snapshot: Option<&Snapshot>, now: f64, allow_selected: bool) -> Option<Reading> {
    let snapshot = snapshot.filter(|s| s.healthy && fresh_now(s, now))?;
    let selected = snapshot.fields.get("asteroid_selected")?;
    if !selected.valid || selected.observed_at != snapshot.acquired_at
        || (selected.value != json!(false) && !(allow_selected && selected.value == json!(true))) {
        return None;
    }
    let scanner = stationary_scan_values(Some(snapshot), now).unwrap_or_default();
    let mut values = Reading::new();
    for name in ["speed", "hull_current", "hull_max"] {
        match snapshot.fields.get(name) {
            Some(field) if field.valid && field.observed_at == snapshot.acquired_at => {
                values.insert(name.into(), field.value.clone());
            }
            _ => { values.insert(name.into(), scanner.get(name)?.clone()); }
        }
    }
    let numbers: Vec<f64> = values.values().map(number).collect::<Option<_>>()?;
    let (speed, hull, maximum) = (numbers[0], numbers[1], numbers[2]);
    if speed != 0.0 || hull <= 0.0 || !hull_ok(hull, maximum) {
        return None;
    }
    values.insert("context".into(), snapshot.context().plain());
    values.insert("sequence".into(), json!(snapshot.sequence));
    values.insert("acquired_at".into(), float(snapshot.acquired_at));
    values.insert("scan_scope".into(), json!("stopped_scene"));
    Some(values)
}

/// The selected target and own ship, read in one fresh image; `Err` names what is missing.
pub fn target_reading(snapshot: Option<&Snapshot>, now: f64, require_stopped: bool, require_hull: bool, for_scan: bool)
    -> Result<Reading, String> {
    let Some(snapshot) = snapshot else { return Err("no_current_image".into()) };
    if !snapshot.healthy || !fresh_now(snapshot, now) {
        return Err("unhealthy_or_stale_current_image".into());
    }
    let mut values = Reading::new();
    let mut scanner_only = false;
    let scanner = if for_scan { stationary_scan_values(Some(snapshot), now) } else { None };
    for name in TARGET_FIELDS {
        match snapshot.fields.get(name) {
            Some(field) if field.valid && field.observed_at == snapshot.acquired_at
                && 0.0 <= now - field.observed_at && now - field.observed_at < 2.0 => {
                values.insert(name.into(), field.value.clone());
            }
            _ => {
                if let Some(value) = scanner.as_ref().and_then(|s| s.get(name)) {
                    values.insert(name.into(), value.clone());
                    scanner_only = true;
                } else if name == "speed" && !require_stopped {
                    values.insert(name.into(), Value::Null); // flying: speed is not needed, and blinks out at times
                } else {
                    return Err(format!("invalid_or_stale_{name}"));
                }
            }
        }
    }
    let speed = &values["speed"];
    if (require_stopped || !speed.is_null())
        && number(speed).is_none_or(|s| s < 0.0 || require_stopped && s != 0.0) {
        return Err("stationary_ship_required".into());
    }
    if values["asteroid_selected"] != json!(true) || !values["target_identity"].as_str().is_some_and(|s| !s.is_empty())
        || portrait(&values["target_portrait"]).is_none() {
        return Err("fresh_selected_asteroid_required".into());
    }
    for name in ["distance", "target_max_hp", "hull_current", "hull_max"] {
        if number(&values[name]).is_none_or(|v| v <= 0.0) {
            return Err(format!("invalid_{name}"));
        }
    }
    let (hull, maximum) = (number(&values["hull_current"]).unwrap(), number(&values["hull_max"]).unwrap());
    if hull > maximum {
        return Err("invalid_hull_current".into());
    }
    if require_hull && !hull_ok(hull, maximum) {
        return Err("hull_below_half".into());
    }
    if let Some(track) = snapshot.fields.get("selection_track_id")
        && (!track.valid || track.observed_at != snapshot.acquired_at || !is_int(&track.value)
            || track.value.as_i64().is_none_or(|v| v < 1)) {
        return Err("local_selection_continuity_unverified".into());
    }
    for name in ["view_revision", "selection_revision"] {
        if let Some(revision) = snapshot.fields.get(name)
            && (!revision.valid || revision.observed_at != snapshot.acquired_at || !is_int(&revision.value)
                || revision.value.as_i64().is_none_or(|v| v < 0)) {
            return Err(format!("invalid_or_stale_{name}"));
        }
    }
    if scanner_only {
        values.insert("scanner_only".into(), json!(true));
    }
    values.insert("context".into(), snapshot.context().plain());
    values.insert("sequence".into(), json!(snapshot.sequence));
    values.insert("acquired_at".into(), float(snapshot.acquired_at));
    for name in ["view_revision", "selection_revision", "selection_track_id"] {
        let value = snapshot.fields.get(name).filter(|f| f.valid && f.observed_at == snapshot.acquired_at)
            .map_or(Value::Null, |f| f.value.clone());
        values.insert(name.into(), value);
    }
    Ok(values)
}

/// Write a run's stop request once: the first stopper's text is the run's cause (a later
/// "dashboard closing" does not hide the user's own stop, nor the reverse).
pub fn request_stop(cancel: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(cancel) {
        Ok(mut out) => out.write_all(text.as_bytes()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn get_or_null<'a>(reading: &'a Reading, name: &str) -> &'a Value {
    reading.get(name).unwrap_or(&Value::Null)
}

pub fn same_target(first: Option<&Reading>, current: Option<&Reading>) -> bool {
    let (Some(first), Some(current)) = (first.filter(|f| !f.is_empty()), current.filter(|c| !c.is_empty())) else {
        return false;
    };
    let cells = |reading: &Reading| reading.get("target_portrait").and_then(Value::as_array).cloned().unwrap_or_default();
    let difference: f64 = cells(first).iter().zip(cells(current).iter())
        .map(|(a, b)| (a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0)).abs()).sum::<f64>() / 144.0;
    first.get("context") == current.get("context")
        && py_eq(get_or_null(first, "target_identity"), get_or_null(current, "target_identity"))
        && py_eq(get_or_null(first, "target_max_hp"), get_or_null(current, "target_max_hp"))
        && ["view_revision", "selection_revision", "selection_track_id"].iter()
            .all(|name| py_eq(get_or_null(first, name), get_or_null(current, name)))
        && difference <= 0.75
}

/// `json.dumps(value, sort_keys=True)`.
fn sorted_dumps(value: &Value) -> String {
    fn sort(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&map[k]))).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    pyjson::dumps(&sort(value), pyjson::DEFAULT).unwrap_or_default()
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub type SnapshotProvider = Arc<dyn Fn() -> Result<Option<Arc<Snapshot>>, Exception> + Send + Sync>;
pub type FocusHandover = Arc<dyn Fn(&str) -> Result<Value, Exception> + Send + Sync>;
pub type TrackProvider = Arc<dyn Fn(&Snapshot) -> Result<Option<SelectionTrack>, Exception> + Send + Sync>;
pub type RunEnd = Arc<dyn Fn(Value) + Send + Sync>;

/// The keyword arguments Python's controller passed its runner.
/// Called with each delivered request of a run (the requested record, as Python passed it) and its outcome.
pub type OnDelivery = Arc<dyn Fn(&ActionRecord, &str) + Send + Sync>;

pub struct RunArgs {
    pub output: PathBuf,
    pub cancel_file: PathBuf,
    pub expected_target: Option<Reading>,
    pub assessment: Value,
    pub on_progress: Arc<dyn Fn(&Path) + Send + Sync>,
    pub on_delivery: OnDelivery,
    pub may_deliver: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The injected runner: it owns guarded subflows.
pub trait Runner: Send + Sync {
    fn run(&self, name: &str, args: RunArgs) -> Result<Value, Exception>;
    /// `getattr(runner, "supports_" + name, False)`.
    fn supports(&self, _name: &str) -> bool {
        false
    }
    /// Whether the runner has the method `close_map`, `stop_movement` or `bring_game_forward`.
    fn has(&self, _method: &str) -> bool {
        false
    }
    fn close_map(&self) -> Result<Value, Exception> {
        Err(Exception::new("AttributeError", "close_map"))
    }
    fn stop_movement(&self) -> Result<Value, Exception> {
        Err(Exception::new("AttributeError", "stop_movement"))
    }
    /// The desktop step after a Windows interruption: whether the game came in front.
    fn bring_game_forward(&self, _stop: &Arc<Event>) -> bool {
        true
    }
}

/// `ManualAssistController(...)`'s keyword arguments.
pub struct Options {
    pub snapshot_provider: SnapshotProvider,
    pub runner: Option<Arc<dyn Runner>>,
    pub activation_ready: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    pub clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub arming_seconds: f64,
    pub wheel_point: Option<Value>,
    pub focus_handover: Option<FocusHandover>,
    pub selection_track_provider: Option<TrackProvider>,
    pub action_output_root: Option<PathBuf>,
    pub focus_handover_capability: Option<FocusHandover>,
    pub wheel_point_description: Value,
}

impl Options {
    pub fn new(snapshot_provider: SnapshotProvider) -> Self {
        Options { snapshot_provider, runner: None, activation_ready: None, clock: Arc::new(crate::clock::monotonic),
                  arming_seconds: 15.0, wheel_point: None, focus_handover: None, selection_track_provider: None,
                  action_output_root: None, focus_handover_capability: None, wheel_point_description: Value::Null }
    }
}

#[derive(Default)]
struct JobLive {
    state: String,
    input_acknowledged: bool,
    status_path: Option<String>,
    waiting_for: Option<String>,
    focus_handover: Option<Value>,
    driver_error: Option<String>,
}

struct Job {
    name: String,
    id: String,
    runner_name: Option<String>,
    cancel: PathBuf,
    stop: Arc<Event>,
    pin: Option<Reading>,
    assessment: Value,
    deadline: f64,
    focus_requested: bool,
    toggle_request_id: Option<String>,
    request: Option<Value>,
    live: Mutex<JobLive>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Job {
    fn live(&self) -> MutexGuard<'_, JobLive> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Inner {
    job: Option<Arc<Job>>,
    last: IndexMap<String, Map<String, Value>>,
    tokens: VecDeque<(Map<String, Value>, Reading)>,
    closed: bool,
    requested_mode: Value,
    last_ack: Option<Value>,
    focus_handover: Option<FocusHandover>,
    toggle: SelectedScanToggle,
    toggle_stop: Arc<Event>,
    toggle_thread: Option<JoinHandle<()>>,
    toggle_progress: Option<ScanToggleDecision>,
    toggle_focus: Option<Value>,
    last_status_path: Option<String>,
    resumed: HashMap<String, Vec<f64>>,
    resuming: IndexMap<String, Arc<Event>>,
}

fn alive(thread: &Option<JoinHandle<()>>) -> bool {
    thread.as_ref().is_some_and(|t| !t.is_finished())
}

/// What `_current` found: the panel's observation, the target reading or why not, and a token.
struct Current {
    observation: Option<Value>,
    reading: Option<Reading>,
    reason: Option<String>,
    token: Option<Map<String, Value>>,
}

/// Never queues a second input job or promotes Manual to Autopilot.
///
/// The injected runner owns guarded subflows. The controller owns cancellation,
/// fresh human assessment tokens and the input lease until cleanup is evidenced.
/// Nearby automatic discovery remains explicitly unsupported.
pub struct ManualAssistController {
    pub directory: PathBuf,
    pub action_output_root: PathBuf,
    snapshot_provider: RwLock<SnapshotProvider>,
    pub runner: Option<Arc<dyn Runner>>,
    activation_ready: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub arming_seconds: f64,
    focus_handover_capability: Option<FocusHandover>,
    wheel_point: Option<Value>,
    wheel_point_description: Value,
    selection_track_provider: Option<TrackProvider>,
    /// Called on its own thread with each run_ended detail (escalate hands failures to Claude Code).
    on_run_end: Mutex<Option<RunEnd>>,
    inner: Mutex<Inner>,
}

fn reply(accepted: bool, reason: &str, state: Value) -> Value {
    json!({"accepted": accepted, "reason": reason, "state": state})
}

fn make_dir(path: &Path) -> Result<PathBuf, Exception> {
    std::fs::create_dir_all(path).map_err(|e| Exception::new("OSError", e.to_string()))?;
    crate::trace::resolved(path).map_err(|e| Exception::new("OSError", e.to_string()))
}

fn join_within(thread: &Mutex<Option<JoinHandle<()>>>, timeout: f64) {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    loop {
        let finished = thread.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(|t| t.is_finished());
        if finished || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl ManualAssistController {
    pub fn new(directory: impl AsRef<Path>, options: Options) -> Result<Arc<Self>, Exception> {
        if !(options.arming_seconds > 0.0 && options.arming_seconds <= 15.0) {
            return Err(Exception::value("arming_seconds"));
        }
        let directory = make_dir(directory.as_ref())?;
        let action_output_root = match &options.action_output_root {
            Some(root) => make_dir(root)?,
            None => directory.clone(),
        };
        let capability = options.focus_handover_capability.clone().or_else(|| options.focus_handover.clone());
        Ok(Arc::new(ManualAssistController {
            directory, action_output_root, snapshot_provider: RwLock::new(options.snapshot_provider), runner: options.runner,
            activation_ready: options.activation_ready.unwrap_or_else(|| Arc::new(|| None)), clock: options.clock,
            arming_seconds: options.arming_seconds, focus_handover_capability: capability, wheel_point: options.wheel_point,
            wheel_point_description: options.wheel_point_description, selection_track_provider: options.selection_track_provider,
            on_run_end: Mutex::new(None),
            inner: Mutex::new(Inner {
                job: None, last: IndexMap::new(), tokens: VecDeque::new(), closed: false, requested_mode: json!("manual"),
                last_ack: None, focus_handover: options.focus_handover,
                // The F11 toggle is the scan aid while the player flies (flying_scan).
                toggle: SelectedScanToggle::new(4000.0, false).expect("4000 is a valid scanner distance"),
                toggle_stop: Arc::new(Event::new()), toggle_thread: None, toggle_progress: None, toggle_focus: None,
                last_status_path: None, resumed: HashMap::new(), resuming: IndexMap::new(),
            }),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> f64 {
        (self.clock)()
    }

    fn provide(&self) -> Result<Option<Arc<Snapshot>>, Exception> {
        let provider = self.snapshot_provider.read().unwrap_or_else(|e| e.into_inner()).clone();
        provider()
    }

    pub fn set_snapshot_provider(&self, provider: SnapshotProvider) {
        *self.snapshot_provider.write().unwrap_or_else(|e| e.into_inner()) = provider;
    }

    pub fn set_on_run_end(&self, hook: Option<RunEnd>) {
        *self.on_run_end.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    fn supports(&self, name: &str) -> bool {
        self.runner.as_ref().is_some_and(|r| r.supports(name))
    }

    /// Whether the selected-target observer thread still runs (Python's `_toggle_thread.is_alive()`).
    pub fn toggle_thread_alive(&self) -> bool {
        alive(&self.lock().toggle_thread)
    }

    /// The user's Stop everything (F8, the panel, `wingman stop-everything`): ends whatever runs and any
    /// pending restart; later starts are not blocked. `source` says which (F8, panel, cli).
    pub fn stop_everything(self: &Arc<Self>, source: &str) -> Value {
        let (owner, toggle) = {
            let mut inner = self.lock();
            for event in inner.resuming.values() {
                event.set();
            }
            inner.resuming.clear();
            (inner.job.as_ref().map(|j| j.name.clone()), inner.toggle.enabled || alive(&inner.toggle_thread))
        };
        event_log::emit("controller", "stop_everything", None, json!({"owner": owner, "source": source}));
        if toggle && owner.as_deref() != Some("auto_scan_selected") {
            self.stop_action("auto_scan_selected", false, Some(source), None);
        }
        if let Some(owner) = &owner {
            self.stop_action(owner, false, Some(source), None);
        }
        reply(true, if owner.is_some() || toggle { "stopping" } else { "already_idle" }, self.actions_snapshot())
    }

    pub fn focus_handover_snapshot(&self) -> Value {
        let enabled = self.lock().focus_handover.is_some();
        let available = self.focus_handover_capability.is_some();
        json!({"enabled": enabled, "available": available,
               "reason": if available { Value::Null } else { json!("focus_handover_not_attached") }})
    }

    pub fn set_focus_handover(&self, enabled: &Value) -> Value {
        let reason = {
            let mut inner = self.lock();
            let mut reason = (!enabled.is_boolean()).then_some("invalid_focus_handover_setting");
            if inner.closed || inner.job.is_some() || inner.toggle.enabled {
                reason = reason.or(Some("stop_current_routine_before_changing_focus_handover"));
            }
            if truthy(Some(enabled)) && self.focus_handover_capability.is_none() {
                reason = reason.or(Some("focus_handover_not_attached"));
            }
            if reason.is_none() {
                inner.focus_handover = if enabled == &json!(true) { self.focus_handover_capability.clone() } else { None };
            }
            reason
        };
        json!({"accepted": reason.is_none(), "reason": reason.unwrap_or("focus_handover_setting_updated"),
               "state": self.focus_handover_snapshot()})
    }

    /// True when the newest image is read at a measured HUD factor, not the native boxes.
    pub fn scaled_hud(&self) -> bool {
        let Ok(Some(snapshot)) = self.provide() else { return false };
        let value = snapshot.fields.get("hud_scale").filter(|f| f.valid).map(|f| &f.value);
        value.and_then(Value::as_object).is_some_and(|v| v.get("status") != Some(&json!("native")))
    }

    fn current(&self, for_scan: bool, for_visible: bool) -> Current {
        let snapshot = match self.provide() {
            Ok(snapshot) => snapshot,
            Err(exc) => return Current { observation: None, reading: None, token: None,
                                         reason: Some(format!("snapshot_provider_failure: {}", exc.described())) },
        };
        let now = self.now();
        let snapshot = snapshot.as_deref();
        let (reading, reason) = match target_reading(snapshot, now, true, true, for_scan) {
            Ok(reading) => (Some(reading), None),
            Err(reason) => (None, Some(reason)),
        };
        let token_reading = if for_visible { scan_scene_reading(snapshot, now, true) }
            else { reading.clone().or_else(|| if for_scan { scan_scene_reading(snapshot, now, false) } else { None }) };
        let mut observation = None;
        let mut token = None;
        if let Some(snapshot) = snapshot {
            const SHOWN: [&str; 8] = ["hud_scale", "target_current_hp", "ship_telemetry", "stationary_scan_evidence",
                "selected_scan_result", "selected_marker_scan_state", "selection_track_id", "selected_scan_resource"];
            let mut fields = Map::new();
            for (name, field) in &snapshot.fields {
                if TARGET_FIELDS.contains(&name.as_str()) || SHOWN.contains(&name.as_str()) {
                    fields.insert(name.clone(), json!({"value": if field.valid { field.value.clone() } else { Value::Null },
                        "valid": field.valid, "reason": field.reason, "observed_at": float(field.observed_at),
                        "fresh": 0.0 <= now - field.observed_at && now - field.observed_at < 2.0}));
                }
            }
            let mut shown = Map::new();
            shown.insert("sequence".into(), json!(snapshot.sequence));
            shown.insert("acquired_at".into(), float(snapshot.acquired_at));
            shown.insert("age_seconds".into(), float(now - snapshot.acquired_at));
            shown.insert("healthy".into(), json!(snapshot.healthy));
            shown.insert("window_id".into(), json!(snapshot.window_id));
            shown.insert("frame_size".into(), json!([snapshot.frame_size.0, snapshot.frame_size.1]));
            let copied: Vec<(&str, Value)> = ["target_identity", "distance", "speed"].iter()
                .map(|name| (*name, fields.get(*name).and_then(|f| f.get("value")).cloned().unwrap_or(Value::Null))).collect();
            shown.insert("fields".into(), Value::Object(fields));
            for (name, value) in copied {
                shown.insert(name.into(), value);
            }
            if let Some(evidence) = snapshot.fields.get("ocr_evidence").filter(|e| e.valid)
                && let Some(calibration) = evidence.value.get("startup_calibration").filter(|c| c.is_object()) {
                shown.insert("layout_calibration".into(), calibration.clone());
            }
            observation = Some(Value::Object(shown));
            if let Some(token_reading) = &token_reading {
                let scene = token_reading.get("scan_scope") == Some(&json!("stopped_scene"));
                // The portrait raster varies between captures of one unchanged
                // target, so it is compared with same_target's tolerance at start
                // rather than hashed exactly into the scene key.
                let names: &[&str] = if scene { &["context", "hull_max", "scan_scope"] } else {
                    &["context", "target_identity", "target_max_hp", "hull_max", "view_revision", "selection_revision",
                      "selection_track_id"] };
                let stable: Map<String, Value> = names.iter().map(|n| (n.to_string(), get_or_null(token_reading, n).clone())).collect();
                let key = sha256_hex(&sorted_dumps(&Value::Object(stable.clone())));
                let token_id = sha256_hex(&format!("{key}{}{}", snapshot.sequence, pyjson::float_repr(snapshot.acquired_at)));
                let view = stable.get("view_revision").is_some_and(|v| !v.is_null());
                let mut issued = Map::new();
                issued.insert("token".into(), json!(token_id));
                issued.insert("context_key".into(), json!(key));
                issued.insert("observation_sequence".into(), json!(snapshot.sequence));
                issued.insert("acquired_at".into(), float(snapshot.acquired_at));
                issued.insert("expires_at".into(), float(snapshot.acquired_at + self.arming_seconds));
                issued.insert("window_id".into(), json!(snapshot.window_id));
                issued.insert("target_identity".into(), get_or_null(token_reading, "target_identity").clone());
                issued.insert("scan_scope".into(), json!(if scene { "stopped_scene" } else { "selected_target" }));
                issued.insert("wheel_point".into(), self.wheel_point.clone().unwrap_or(Value::Null));
                issued.insert("flight_point_description".into(), self.wheel_point_description.clone());
                issued.insert("flight_point_assessed".into(), json!(false));
                issued.insert("view_assurance".into(),
                              json!(if view { "image_view_revision" } else { "supervisor_assessment_only" }));
                let mut inner = self.lock();
                if !inner.tokens.iter().any(|(row, _)| row["token"] == json!(token_id)) {
                    if inner.tokens.len() == 32 {
                        inner.tokens.pop_front();
                    }
                    inner.tokens.push_back((issued.clone(), token_reading.clone()));
                }
                token = Some(issued);
            }
        }
        Current { observation, reading, reason, token }
    }

    pub fn actions_snapshot(&self) -> Value {
        let current = self.current(true, false);
        let visible_token = if self.supports("visible_scan") { self.current(true, true).token } else { None };
        let (scan_reading, scan_reason) = (current.reading.clone(), current.reason.clone());
        let mut reason = current.reason.clone();
        if current.reading.as_ref().is_some_and(|r| truthy(r.get("scanner_only"))) {
            reason = Some("calibrated_navigation_evidence_required".into());
        }
        let token = current.token.clone();
        struct Seen { owner: Option<String>, state: String, run_id: Option<String>, acknowledged: bool,
                      waiting_for: Option<String>, focus_handover: Option<Value> }
        let (seen, last, closed, toggle_enabled, toggle_draining, toggle_progress, toggle_status, toggle_focus, resuming, status_path) = {
            let inner = self.lock();
            let seen = inner.job.as_ref().map(|job| {
                let live = job.live();
                Seen { owner: Some(job.name.clone()), state: live.state.clone(), run_id: Some(job.id.clone()),
                       acknowledged: live.input_acknowledged, waiting_for: live.waiting_for.clone(),
                       focus_handover: live.focus_handover.clone() }
            });
            let toggle_alive = alive(&inner.toggle_thread);
            let mut status = inner.toggle.status();
            status.insert("native_input_owned".into(), json!(seen.as_ref().is_some_and(|s|
                s.owner.as_deref() == Some("auto_scan_selected") && s.acknowledged)));
            status.insert("observation_worker_running".into(), json!(toggle_alive));
            let job_status = inner.job.as_ref().and_then(|j| j.live().status_path.clone());
            (seen, inner.last.clone(), inner.closed, inner.toggle.enabled, toggle_alive && !inner.toggle.enabled,
             inner.toggle_progress.clone(), status, inner.toggle_focus.clone(),
             inner.resuming.keys().cloned().collect::<Vec<_>>(), job_status.or_else(|| inner.last_status_path.clone()))
        };
        let owner = seen.as_ref().and_then(|s| s.owner.clone());
        let state = seen.as_ref().map_or("idle".to_string(), |s| s.state.clone());
        let control = seen.as_ref().is_some_and(|s| s.acknowledged);
        let status: Option<Value> = status_path.as_ref().and_then(|path| {
            let meta = std::fs::metadata(path).ok()?;
            if meta.len() > 8 * 1024 * 1024 {
                return None;
            }
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
        });
        let execution = status.as_ref().and_then(|s| s.get("execution")).filter(|e| truthy(Some(e))).cloned()
            .unwrap_or_else(|| json!({}));
        let exec = |name: &str| execution.get(name).cloned().unwrap_or(Value::Null);
        let runner_attached = self.runner.is_some();
        let mut routines_out = Map::new();
        for (name, (kind, scope)) in routines() {
            let owns = owner.as_deref() == Some(name);
            let mut blocked: Option<String> = closed.then(|| "controller_closed".into());
            if !runner_attached {
                blocked = blocked.or(Some("controller_not_attached".into()));
            }
            if owner.is_some() {
                blocked = blocked.or(Some(if !owns { "input_owner_conflict" } else if state == "faulted" { "cleanup_unresolved" }
                    else if state == "stopping" { "cleanup_in_progress" } else { "already_active" }.into()));
            }
            if toggle_enabled && name != "auto_scan_selected" {
                blocked = blocked.or(Some("stop_selected_scan_toggle_before_other_action".into()));
            }
            if toggle_draining {
                blocked = blocked.or(Some("selected_scan_toggle_stopping".into()));
            }
            let mut waiting: Option<String> = None;
            let mut active = owns;
            if TOKENLESS.contains(&name) {
                if !self.supports(name) {
                    blocked = blocked.or(Some(unsupported(runner_attached, name)));
                }
            } else if VISIBLE_SCANS.contains(&name) {
                let capable = self.supports("visible_scan");
                let scene = match self.provide() {
                    Ok(snapshot) => scan_scene_reading(snapshot.as_deref(), self.now(), true),
                    Err(_) => None,
                };
                if !capable {
                    blocked = blocked.or(Some(unsupported(runner_attached, name)));
                }
                if scene.is_none() || visible_token.is_none() {
                    blocked = blocked.or(Some("fresh_stopped_scene_required".into()));
                }
            } else if name == "auto_scan_selected" {
                if self.selection_track_provider.is_none() {
                    blocked = blocked.or(Some("selected_scan_continuity_provider_not_attached".into()));
                }
                // Enable on a stopped image; once ON the toggle waits during
                // human flight without ever requesting braking or thrust.
                if !token.as_ref().is_some_and(|t| t.get("scan_scope") == Some(&json!("stopped_scene"))) {
                    blocked = blocked.or(scan_reason.clone());
                }
                if token.is_none() {
                    blocked = blocked.or(Some("fresh_selected_image_context_required".into()));
                }
                active = toggle_enabled || toggle_draining || owns;
                waiting = if active { toggle_progress.as_ref().map(|p| p.reason.clone()) } else { None };
            } else {
                blocked = blocked.or(if name == "scan_selected" { scan_reason.clone() } else { reason.clone() });
                if name == "scan_selected" && scan_reading.as_ref().is_some_and(|r| number(&r["distance"]).unwrap_or(0.0) > 4000.0) {
                    blocked = blocked.or(Some("selected_target_outside_scanner_range".into()));
                }
            }
            if resuming.iter().any(|r| r == name) {
                // Bringing the game forward to start again: still on, and the user's stop reaches it.
                active = true;
                waiting = Some("resuming".into());
            }
            let item = last.get(name).cloned().unwrap_or_default();
            let available = runner_attached && (!VISIBLE_SCANS.contains(&name) || self.supports("visible_scan"))
                && (!TOKENLESS.contains(&name) || self.supports(name))
                && (name != "auto_scan_selected" || self.selection_track_provider.is_some());
            let item_state = if owns { json!(state) } else if active { json!("waiting") }
                else { item.get("state").cloned().unwrap_or(json!("idle")) };
            let visible_scan = if owns { exec("visible_scan") } else {
                item.get("result").filter(|r| truthy(Some(r))).and_then(|r| r.get("probe_evidence"))
                    .and_then(|p| p.get("visible_scan")).cloned().unwrap_or(Value::Null) };
            let mut row = json!({"kind": kind, "input_scope": scope, "available": available, "ready": blocked.is_none(),
                "start_allowed": !closed && runner_attached && owner.is_none() && blocked.is_none() && !toggle_enabled,
                "reason": blocked, "active": active, "state": item_state,
                "phase": if owns { exec("phase") } else { item.get("phase").cloned().unwrap_or(Value::Null) },
                "processing": if owns { exec("processing") } else { Value::Null },
                "waiting_for": if owns { exec("waiting_for") } else { json!(waiting) },
                "expected_next_step": if owns { exec("expected_next_step") } else if active {
                    json!("wait for fresh stationary selected target; do not move or retarget the ship") } else { Value::Null },
                "result": item.get("result").cloned().unwrap_or(Value::Null), "error": item.get("error").cloned().unwrap_or(Value::Null),
                "loop": if owns { exec("loop") } else { Value::Null },
                "visible_scan": visible_scan});
            let fields = row.as_object_mut().unwrap();
            let mut update = |pairs: &[(&str, Value)]| for (k, v) in pairs { fields.insert(k.to_string(), v.clone()); };
            if name == "auto_scan_selected" && active && !owns {
                update(&[("phase", json!("waiting")), ("processing", json!("observing the human-selected target")),
                         ("state", json!("waiting")), ("waiting_for", json!(waiting)),
                         ("expected_next_step", json!("scan at most once per continuous selected track when stopped; no braking or retargeting"))]);
                if toggle_draining {
                    update(&[("state", json!("stopping")), ("phase", json!("cleanup")),
                             ("processing", json!("draining the stopped selected-target observer")),
                             ("waiting_for", json!("the prior observation worker to finish")),
                             ("expected_next_step", json!("release observer lifecycle after its worker drains; no further scan can be reserved"))]);
                }
            }
            let job_waiting = seen.as_ref().and_then(|s| s.waiting_for.clone());
            if owns && state == "arming" {
                update(&[("phase", json!("awaiting_game_focus")), ("processing", json!("arming the explicitly requested action")),
                         ("waiting_for", json!(job_waiting.clone().unwrap_or("game window focus and a fresh unchanged target".into()))),
                         ("expected_next_step", json!("start only after revalidation before the 15-second arming deadline"))]);
            }
            if owns && (state == "stopping" || state == "faulted") && job_waiting.is_some() {
                update(&[("waiting_for", json!(job_waiting))]);
            }
            if owns && state == "faulted" {
                update(&[("phase", json!("faulted")), ("processing", json!("action cleanup remains unresolved")),
                         ("waiting_for", json!("fresh image-verified stop and drained input ownership")),
                         ("expected_next_step", json!("human intervention or explicit recovery is required; new actions remain blocked"))]);
            }
            routines_out.insert(name.into(), row);
        }
        let artifacts = status_path.as_ref().map_or(Value::Null, |path| json!({"status": path,
            "directory": Path::new(path).parent().map_or(String::new(), |p| p.display().to_string())}));
        let focus = match &seen {
            Some(seen) => seen.focus_handover.clone().unwrap_or(Value::Null),
            None if toggle_enabled => toggle_focus.unwrap_or(Value::Null),
            None => Value::Null,
        };
        let focus_enabled = self.lock().focus_handover.is_some();
        let mut out = json!({"actual_mode": "manual", "focus_handover_enabled": focus_enabled,
            "app_control_enabled": control, "decisions_enabled": false, "routine_decisions_enabled": state == "active",
            "attached_controller": "manual_assist",
            "ownership": {"owner": owner, "state": state, "run_id": seen.as_ref().and_then(|s| s.run_id.clone()),
                          "input_scope": owner.as_deref().and_then(routine).map(|(_, scope)| scope)},
            "routines": routines_out, "current_observation": current.observation,
            "assessment_context": token.map(Value::Object), "visible_assessment_context": visible_token.map(Value::Object),
            "selected_scan_toggle": toggle_status, "action_artifacts": artifacts, "focus_handover": focus});
        let fields = out.as_object_mut().unwrap();
        for name in ["last_input_intent", "last_input_delivery", "last_confirmed_effect"] {
            fields.insert(name.into(), exec(name));
        }
        out
    }

    pub fn snapshot(&self) -> Value {
        let state = self.actions_snapshot();
        let inner = self.lock();
        json!({"actual_mode": "manual", "requested_mode": inner.requested_mode, "pending": false,
               "app_control_enabled": state["app_control_enabled"], "decisions_enabled": false,
               "attached_controller": "manual_assist", "autopilot_available": false,
               "reason": "manual_assist_only", "last_ack": inner.last_ack})
    }

    pub fn request(&self, mode: &Value) -> Value {
        let manual = mode == &json!("manual");
        {
            let mut inner = self.lock();
            inner.requested_mode = mode.clone();
            inner.last_ack = Some(json!({"requested_mode": mode, "accepted": manual,
                "reason": if manual { Value::Null } else { json!("autopilot_not_attached") }, "at_utc": utc_isoformat()}));
        }
        json!({"accepted": manual, "reason": if manual { Value::Null } else { json!("autopilot_not_attached") },
               "state": self.snapshot()})
    }

    fn refuse(&self, name: &str, reason: &str) -> Value {
        event_log::emit("controller", "start_refused", None, json!({"routine": name, "reason": reason}));
        reply(false, reason, self.actions_snapshot())
    }

    #[allow(clippy::too_many_arguments)] // one per Python ManualJob field set at its start
    fn new_job(&self, name: &str, runner_name: Option<&str>, pin: Option<Reading>, assessment: Value, deadline: f64,
               focus_requested: bool, toggle_request_id: Option<String>, request: Option<Value>) -> Arc<Job> {
        let id = format!("manual-assist-{}", uuid::Uuid::new_v4().simple());
        Arc::new(Job {
            name: name.into(), runner_name: runner_name.map(str::to_string), cancel: self.directory.join(format!("{id}.cancel")),
            id, stop: Arc::new(Event::new()), pin, assessment, deadline, focus_requested, toggle_request_id, request,
            live: Mutex::new(JobLive { state: "arming".into(), ..JobLive::default() }), thread: Mutex::new(None),
        })
    }

    fn launch(self: &Arc<Self>, job: &Arc<Job>, thread_name: &str) {
        let (controller, running) = (self.clone(), job.clone());
        let handle = std::thread::Builder::new().name(thread_name.into())
            .spawn(move || controller.run(&running)).expect("spawn the routine thread");
        *job.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    fn busy(inner: &Inner) -> bool {
        inner.job.is_some() || inner.closed || inner.toggle.enabled || alive(&inner.toggle_thread)
    }

    pub fn start_action(self: &Arc<Self>, name: &str, request: Option<&Value>) -> Result<Value, Exception> {
        if routine(name).is_none() {
            return Ok(reply(false, "unknown_routine", self.actions_snapshot()));
        }
        let request = if truthy(request) { request.unwrap().clone() } else { json!({}) };
        if !request.is_object() {
            return Ok(reply(false, "invalid_action_request", self.actions_snapshot()));
        }
        if TOKENLESS.contains(&name) {
            return Ok(self.start_tokenless(name, &request));
        }
        let current = self.current(["scan_selected", "auto_scan_selected", "scan_nearby_unscanned", "scan_field"].contains(&name),
                                   VISIBLE_SCANS.contains(&name));
        let (mut reading, reason, token) = (current.reading, current.reason, current.token);
        let mut rejection: Option<String> = None;
        if name == "approach_current_target" && self.scaled_hud() {
            // Approach's flight checks have native readers only.
            rejection = Some("approach_requires_native_hud_scale".into());
        }
        let issued = {
            let inner = self.lock();
            if inner.closed {
                rejection = rejection.or(Some("controller_closed".into()));
            }
            if inner.job.is_some() {
                rejection = rejection.or(Some("input_owner_conflict".into()));
            }
            if inner.toggle.enabled {
                rejection = rejection.or(Some("selected_scan_toggle_already_active".into()));
            } else if alive(&inner.toggle_thread) {
                rejection = rejection.or(Some("selected_scan_toggle_stopping".into()));
            }
            if self.runner.is_none() {
                rejection = rejection.or(Some("controller_not_attached".into()));
            }
            let wanted = request.get("assessment_token");
            inner.tokens.iter().find(|(row, _)| Some(&row["token"]) == wanted).cloned()
        };
        let mut assessment = json!({});
        if !VISIBLE_SCANS.contains(&name) || self.supports("visible_scan") {
            let mut scene_watch = name == "auto_scan_selected"
                && token.as_ref().is_some_and(|t| t.get("scan_scope") == Some(&json!("stopped_scene")));
            if VISIBLE_SCANS.contains(&name) {
                reading = scan_scene_reading(self.provide()?.as_deref(), self.now(), true);
                scene_watch = reading.is_some();
            }
            if !scene_watch {
                rejection = rejection.or(reason.clone());
            }
            if name == "auto_scan_selected" && self.selection_track_provider.is_none() {
                rejection = rejection.or(Some("selected_scan_continuity_provider_not_attached".into()));
            }
            let stale = match (&issued, &token) {
                (Some((issued, issued_reading)), Some(token)) => issued["context_key"] != token["context_key"]
                    || !(0.0 <= self.now() - issued["acquired_at"].as_f64().unwrap_or(f64::NAN)
                         && self.now() - issued["acquired_at"].as_f64().unwrap_or(f64::NAN) < self.arming_seconds)
                    || token.get("scan_scope") == Some(&json!("selected_target")) && !same_target(Some(issued_reading), reading.as_ref()),
                _ => true,
            };
            if stale {
                rejection = rejection.or(Some("fresh_target_assessment_token_required".into()));
            }
            assessment = request.get("supervisor_assessment").cloned().unwrap_or(json!({}));
            let required: &[&str] = if name == "approach_current_target" {
                &["clear_corridor", "aligned_heading", "safe_stopped_scene", "flight_point"] } else { &["safe_stopped_scene"] };
            if !assessment.is_object() || required.iter().any(|key| assessment.get(*key) != Some(&json!(true))) {
                rejection = rejection.or(Some("fresh_supervisor_assessments_required".into()));
            }
            if name == "scan_selected" && reading.as_ref().is_some_and(|r| number(get_or_null(r, "distance")).unwrap_or(0.0) > 4000.0) {
                rejection = rejection.or(Some("selected_target_outside_scanner_range".into()));
            }
        } else {
            rejection = rejection.or(Some(unsupported(self.runner.is_some(), name)));
        }
        if let Some(rejection) = rejection {
            return Ok(self.refuse(name, &rejection));
        }
        let (issued_token, issued_reading) = issued.expect("an accepted start has its token");
        if name == "auto_scan_selected" {
            let busy = {
                let mut inner = self.lock();
                if Self::busy(&inner) {
                    true
                } else {
                    inner.toggle.start()?;
                    let stop = Arc::new(Event::new());
                    inner.toggle_stop = stop.clone();
                    let (controller, context, assessment) = (self.clone(), issued_reading["context"].clone(), assessment.clone());
                    inner.toggle_thread = Some(std::thread::Builder::new().name("manual-selected-scan-toggle".into())
                        .spawn(move || controller.run_toggle(context, assessment, stop)).expect("spawn the toggle thread"));
                    false
                }
            };
            if busy {
                return Ok(self.refuse(name, "input_owner_conflict"));
            }
            event_log::emit("controller", "toggle_on", None, json!({"routine": name}));
            return Ok(reply(true, "selected_scan_toggle_enabled", self.actions_snapshot()));
        }
        let busy = {
            // Recheck inside the reservation lock: concurrent API requests have
            // one winner even if each checked readiness before either reserved.
            let mut inner = self.lock();
            if Self::busy(&inner) {
                true
            } else {
                let job = self.new_job(name, None, reading, assessment, issued_token["expires_at"].as_f64().unwrap_or(0.0),
                                       true, None, None);
                inner.job = Some(job.clone());
                self.launch(&job, &format!("manual-assist-{name}"));
                false
            }
        };
        if busy {
            return Ok(self.refuse(name, "input_owner_conflict"));
        }
        Ok(reply(true, "arming", self.actions_snapshot()))
    }

    /// No scene token: the routine reads its own images; ownership and focus still gate it.
    fn start_tokenless(self: &Arc<Self>, name: &str, request: &Value) -> Value {
        let mut rejection: Option<String> = None;
        let mut assessment = Map::new();
        let get = |key: &str| request.get(key);
        let chosen_list = |key: &str, allowed: &[&str]| -> Option<Vec<Value>> {
            let items = get(key)?.as_array().filter(|items| !items.is_empty())?;
            if !items.iter().all(|item| item.as_str().is_some_and(|i| allowed.contains(&i))) {
                return None;
            }
            let mut unique: Vec<Value> = Vec::new();
            for item in items {
                if !unique.contains(item) {
                    unique.push(item.clone());
                }
            }
            Some(unique)
        };
        if name == "spectris_farm" {
            // The player's target toggles, as Auto-mine's resources.
            match chosen_list("targets", &FARM_TARGETS) {
                None => rejection = rejection.or(Some("farm_targets_required".into())),
                Some(targets) => { assessment.insert("targets".into(), Value::Array(targets)); }
            }
            // Optional: blue prey hunts Colonial NPCs, both hunts yellow and blue; max_hp bounds what
            // is fired at; platform_hp is the spot's platform (Bonamist's Medium Interdiction
            // Platform: 4250); one_at_a_time keeps every rocket on a target until it is down.
            let prey = get("prey").cloned().unwrap_or(json!("yellow"));
            let one_at_a_time = get("one_at_a_time").cloned().unwrap_or(Value::Null);
            let exrun = get("exrun_drones").cloned().unwrap_or(json!(false));
            // farm_set_slots: the slots whose plates must agree before the farm fires (its gear set).
            let farm_set = get("farm_set_slots").cloned().unwrap_or(Value::Null);
            let slots_ok = farm_set.is_null() || farm_set.as_array().is_some_and(|slots| !slots.is_empty()
                && slots.iter().all(|slot| slot.as_i64().is_some_and(|n| (1..=8).contains(&n))));
            let limits: Vec<(&str, Value)> = ["max_hp", "platform_hp"].iter().map(|k| (*k, get(k).cloned().unwrap_or(Value::Null))).collect();
            if !["yellow", "blue", "both"].iter().any(|p| prey == json!(p))
                || !(one_at_a_time.is_null() || one_at_a_time.is_boolean()) || !slots_ok || !exrun.is_boolean()
                || limits.iter().any(|(_, v)| !v.is_null() && !(is_int(v) && v.as_i64().is_some_and(|v| v >= 1))) {
                rejection = rejection.or(Some("farm_options_invalid".into()));
            } else {
                assessment.insert("prey".into(), prey);
                if exrun == true {
                    assessment.insert("exrun_drones".into(), exrun);
                }
                if one_at_a_time == json!(true) {
                    assessment.insert("one_at_a_time".into(), json!(true));
                }
                if !farm_set.is_null() {
                    assessment.insert("farm_set_slots".into(), farm_set);
                }
                for (key, value) in limits {
                    if truthy(Some(&value)) {
                        assessment.insert(key.into(), value);
                    }
                }
            }
        }
        if name == "auto_mine" {
            // The player's resource toggles. No still-scene token: the run brakes and mends itself.
            match chosen_list("resources", &MINING_RESOURCES) {
                None => rejection = rejection.or(Some("mining_resources_required".into())),
                Some(resources) => assessment = [("resources".to_string(), Value::Array(resources))].into_iter().collect(),
            }
            // How many rocks to scan at a spot before choosing one (none: mine the first wanted).
            match get("survey").cloned().unwrap_or(Value::Null) {
                Value::Null => {}
                Value::Number(n) if n.as_i64().is_some_and(|n| (1..=100).contains(&n)) => {
                    assessment.insert("survey".into(), Value::Number(n));
                }
                _ => rejection = rejection.or(Some("survey_invalid".into())),
            }
            // Stay where the user put the ship (no jumps or moves; a dry spot waits for respawns).
            if get("in_place") == Some(&json!(true)) {
                assessment.insert("in_place".into(), json!(true));
            }
        }
        if name == "ship_change" {
            let chosen = get("ship").cloned().unwrap_or(Value::Null);
            if get("dock") == Some(&json!(true)) && chosen.is_null() {
                // Dock only, or (undock: true) only undock the ship commanded now.
                assessment = json!({"ship": null, "undock": get("undock") == Some(&json!(true))}).as_object().unwrap().clone();
            } else if !chosen.as_str().is_some_and(|s| crate::ship_change::SHIPS.contains(&s)) {
                rejection = rejection.or(Some("ship_required".into()));
            } else {
                let undock = get("undock").cloned().unwrap_or(json!(true)) != json!(false);
                assessment = json!({"ship": chosen, "undock": undock}).as_object().unwrap().clone();
            }
        }
        if name == "gear_change" {
            match crate::gear::parse_ops(get("ship").unwrap_or(&Value::Null), get("ops").unwrap_or(&Value::Null)) {
                Ok(_) => assessment = json!({"ship": request["ship"], "ops": request["ops"]}).as_object().unwrap().clone(),
                Err(_) => rejection = rejection.or(Some("gear_ops_required".into())),
            }
        }
        if name == "ui_probe" {
            let steps = get("steps").cloned().unwrap_or(Value::Null);
            // Checked here, so a bad script is refused before it owns input.
            match crate::ui_probe::parse_steps(&steps) {
                Ok(_) => assessment = [("steps".to_string(), steps)].into_iter().collect(),
                Err(_) => rejection = rejection.or(Some("steps_required".into())),
            }
        }
        if name == "travel" {
            let chosen = get("sector").and_then(Value::as_str);
            match chosen.filter(|c| crate::galaxy_map::SECTORS.iter().any(|(s, _)| s == c)) {
                None => rejection = rejection.or(Some("sector_required".into())),
                Some(sector) => assessment = [("sector".to_string(), json!(sector))].into_iter().collect(),
            }
        }
        if name == "fly_to" {
            match get("spot").and_then(Value::as_str).filter(|s| crate::fly_to::spot_named(s).is_some()) {
                None => rejection = rejection.or(Some("spot_required".into())),
                Some(spot) => assessment = [("spot".to_string(), json!(spot))].into_iter().collect(),
            }
        }
        {
            let mut inner = self.lock();
            if inner.closed {
                rejection = rejection.or(Some("controller_closed".into()));
            }
            if !self.supports(name) {
                rejection = rejection.or(Some(unsupported(self.runner.is_some(), name)));
            }
            if inner.job.is_some() || inner.toggle.enabled || alive(&inner.toggle_thread) {
                rejection = rejection.or(Some("input_owner_conflict".into()));
            }
            if rejection.is_none() {
                let job = self.new_job(name, None, None, Value::Object(assessment), self.now() + self.arming_seconds, true, None,
                                       Some(request.clone()));
                inner.job = Some(job.clone());
                self.launch(&job, &format!("manual-assist-{name}"));
            }
        }
        if let Some(rejection) = rejection {
            return self.refuse(name, &rejection);
        }
        reply(true, "arming", self.actions_snapshot())
    }

    fn run(self: &Arc<Self>, job: &Arc<Job>) {
        let _run = event_log::run(&job.id);
        self.run_job(job);
    }

    fn arm_and_run(&self, job: &Arc<Job>, ran: &mut bool) -> Result<Value, Exception> {
        let mut handed_over = false;
        loop {
            if job.stop.is_set() {
                return Err(Exception::runtime("action_canceled_before_input"));
            }
            if TOKENLESS.contains(&job.name.as_str()) {
                // no scene token; foreground is still required below
            } else if VISIBLE_SCANS.contains(&job.name.as_str()) {
                let current = scan_scene_reading(self.provide()?.as_deref(), self.now(), true);
                if !current.is_some_and(|c| Some(&c["context"]) == job.pin.as_ref().and_then(|p| p.get("context"))) {
                    return Err(Exception::runtime("requested_stopped_scene_changed"));
                }
            } else if job.runner_name.as_deref() == Some("scan_flying") {
                // The player flies: the range changes, the asteroid must not.
                match target_reading(self.provide()?.as_deref(), self.now(), false, false, true) {
                    Err(reason) => return Err(Exception::runtime(reason)),
                    Ok(current) => if !same_target(job.pin.as_ref(), Some(&current))
                        || number(&current["distance"]).unwrap_or(0.0) > 4000.0 {
                        return Err(Exception::runtime("requested_target_or_context_changed"));
                    },
                }
            } else {
                let current = self.current(job.name == "scan_selected" || job.name == "auto_scan_selected", false);
                if let Some(reason) = current.reason {
                    return Err(Exception::runtime(reason));
                }
                let distance = |r: Option<&Reading>| r.and_then(|r| number(get_or_null(r, "distance"))).unwrap_or(f64::NAN);
                // NaN (a distance unread) is a change, as Python's `not (... <= 5)`.
                #[allow(clippy::neg_cmp_op_on_partial_ord)]
                let moved = !((distance(current.reading.as_ref()) - distance(job.pin.as_ref())).abs() <= 5.0);
                if !same_target(job.pin.as_ref(), current.reading.as_ref()) || moved {
                    return Err(Exception::runtime("requested_target_or_context_changed"));
                }
            }
            if self.now() >= job.deadline {
                return Err(Exception::runtime("arming_expired_before_input"));
            }
            let handover = self.lock().focus_handover.clone();
            if let Some(handover) = handover && !handed_over && job.focus_requested {
                let given = handover("start")?;
                job.live().focus_handover = Some(given);
                handed_over = true;
                // Focus change can coincide with a target/camera change;
                // validate the next current image before entering a probe.
                continue;
            }
            let Some(waiting) = (self.activation_ready)() else { break };
            {
                let mut live = job.live();
                if live.waiting_for.as_deref() != Some(waiting.as_str()) {
                    event_log::emit("controller", "arming_waits", Some(&job.id), json!({"waiting_for": waiting}));
                }
                live.waiting_for = Some(waiting);
            }
            job.stop.wait(Some(0.05));
        }
        job.live().state = "active".into();
        event_log::emit("controller", "run_active", Some(&job.id), json!({"routine": job.name}));
        let Some(runner) = self.runner.clone() else {
            return Err(Exception::new("TypeError", "'NoneType' object is not callable"));
        };
        let progress_job = job.clone();
        let on_progress: Arc<dyn Fn(&Path) + Send + Sync> = Arc::new(move |path: &Path| {
            progress_job.live().status_path = Some(path.join("status.json").display().to_string());
        });
        let delivery_job = job.clone();
        let on_delivery: OnDelivery = Arc::new(move |_record, outcome: &str| {
            if outcome == "injected" || outcome == "partial" {
                delivery_job.live().input_acknowledged = true;
            }
        });
        let (gate_job, clock) = (job.clone(), self.clock.clone());
        // A routine armed by a scene token must act on it in time; a tokenless one
        // reads its own scene and may wait (live: Spectris farm found its first drone
        // after 20 s and every click was refused).
        let may_deliver: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
            !gate_job.stop.is_set() && (gate_job.live().input_acknowledged || TOKENLESS.contains(&gate_job.name.as_str())
                || clock() < gate_job.deadline)
        });
        *ran = true;
        runner.run(job.runner_name.as_deref().unwrap_or(&job.name), RunArgs {
            output: self.action_output_root.join(&job.id), cancel_file: job.cancel.clone(), expected_target: job.pin.clone(),
            assessment: job.assessment.clone(), on_progress, on_delivery, may_deliver })
    }

    fn run_job(self: &Arc<Self>, job: &Arc<Job>) {
        event_log::emit("controller", "run_arming", Some(&job.id), json!({"routine": job.runner_name.as_deref().unwrap_or(&job.name),
            "assessment": job.assessment, "owner": job.name}));
        let mut ran = false;
        let mut error: Option<String> = None;
        let result = match self.arm_and_run(job, &mut ran) {
            Ok(result) => Some(result),
            Err(exc) => {
                error = Some(exc.described());
                event_log::error("controller", "run_error", &exc, Some(&job.id), json!({"routine": job.name, "ran": ran}));
                None
            }
        };
        let result = result.filter(|r| truthy(Some(r))).unwrap_or_else(|| json!({"state": "blocked", "reason": error,
            "shutdown": {}, "complete_diagnostics": true}));
        let shutdown = result.get("shutdown").and_then(Value::as_object).cloned().unwrap_or_default();
        let acknowledged = job.live().input_acknowledged;
        let mut clean = shutdown.values().all(|v| truthy(Some(v)))
            && (!ran || ["input_idle", "dispatcher", "recognition", "source"].iter().all(|n| shutdown.get(*n) == Some(&json!(true))));
        // An exception after an input acknowledgment cannot certify drain.
        if error.is_some() && acknowledged {
            clean = false;
        }
        // Input all shut down means the run is over, seen stop or not. Live: holding on to it kept
        // the Auto-mine switch on and every other routine and mode locked out, with nothing left
        // to stop. Each start checks for itself that the ship is still.
        if NAVIGATION_ROUTINES.contains(&job.name.as_str()) && acknowledged && result.get("final_stop_observed") != Some(&json!(true)) {
            error = error.or(Some("navigation_stop_not_observed".into()));
        }
        let (detail, stop, cause) = {
            let mut inner = self.lock();
            let (driver_error, status_path) = { let live = job.live(); (live.driver_error.clone(), live.status_path.clone()) };
            if status_path.is_some() {
                inner.last_status_path = status_path;
            }
            let canceled = (job.stop.is_set() || result.get("cancel_requested") == Some(&json!(true))) && driver_error.is_none();
            let terminal = if !clean { json!("faulted") } else if driver_error.is_some() { json!("blocked") }
                else if canceled { json!("canceled") } else { result.get("state").cloned().unwrap_or(json!("blocked")) };
            let cancel_text = std::fs::read(&job.cancel).ok().map(|b| String::from_utf8_lossy(&b).trim().to_string())
                .filter(|t| !t.is_empty());
            let routine_reason = result.get("reason").filter(|r| truthy(Some(r))).map(pyjson::py_str);
            let because = driver_error.clone().or(error.clone()).or(routine_reason);
            let (stop, cause) = event_log::classify(if canceled { cancel_text.as_deref() } else { None }, because.as_deref());
            let reason = match &driver_error {
                Some(driver) => json!(driver),
                None if canceled && clean => json!(if stop == "manual" { "explicit_stop".to_string() } else { cause.clone() }),
                None => result.get("reason").cloned().unwrap_or(Value::Null),
            };
            let ended_error = driver_error.clone().or(error.clone());
            let phase = if ["blocked", "canceled", "faulted"].iter().any(|t| terminal == json!(t)) { terminal.clone() } else { json!("completed") };
            let ended = json!({"state": terminal, "phase": phase,
                "result": {"state": terminal, "reason": reason, "stop": stop, "stopped_by": cancel_text, "cause": cause,
                           "probe_evidence": result}, "error": ended_error});
            inner.last.insert(job.name.clone(), ended.as_object().unwrap().clone());
            let detail = json!({"stop": stop, "cause": cause, "routine": job.name, "state": terminal, "reason": reason,
                "error": ended_error, "stopped_by": cancel_text, "routine_state": result.get("state").cloned().unwrap_or(Value::Null),
                "routine_reason": result.get("reason").cloned().unwrap_or(Value::Null), "input_acknowledged": acknowledged,
                "clean": clean, "shutdown": result.get("shutdown").cloned().unwrap_or(Value::Null),
                "ownership": if clean { "released" } else { "kept: cleanup unresolved" }});
            event_log::emit("controller", event_log::RUN_END, Some(&job.id), detail.clone());
            if clean {
                if let Some(request_id) = &job.toggle_request_id {
                    let _ = inner.toggle.record_result(Some(request_id), acknowledged, false);
                }
                if inner.job.as_ref().is_some_and(|current| Arc::ptr_eq(current, job)) {
                    inner.job = None;
                }
            } else {
                job.live().state = "faulted".into();
            }
            (detail, stop, cause)
        };
        let hook = self.on_run_end.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            let mut payload = detail.as_object().unwrap().clone();
            payload.insert("run_id".into(), json!(job.id));
            let folder = job.live().status_path.clone().and_then(|p| Path::new(&p).parent().map(|p| p.display().to_string()));
            payload.insert("run_folder".into(), json!(folder));
            let _ = std::thread::Builder::new().name("run-end-hand-over".into()).spawn(move || hook(Value::Object(payload)));
        }
        if clean && stop == "auto" && RESUMABLE.contains(&job.name.as_str()) && event_log::interrupted(Some(&cause)) {
            self.resume(&job.name, job.request.clone().unwrap_or(json!({})), &cause);
        }
        // The raiders are still in the sector and a miner cannot fight: home, which has no outpost to lose.
        let patrol = matches!(job.name.as_str(), "fly_to" | "spectris_farm") && cause == "colonials_nearby";
        if clean && stop == "auto" && (cause == crate::mining::OUTPOST_DESTROYED || patrol) {
            self.resume("travel", json!({"sector": HOME}), &cause);
        }
    }

    /// Bring the game forward and start the routine again, at most RESUME_LIMIT times in
    /// RESUME_WINDOW s each; a stop of the routine meanwhile cancels it.
    fn resume(self: &Arc<Self>, name: &str, request: Value, cause: &str) {
        let (stop, attempt) = {
            let mut inner = self.lock();
            let now = self.now();
            let starts: Vec<f64> = inner.resumed.get(name).cloned().unwrap_or_default().into_iter().filter(|at| now - at < RESUME_WINDOW).collect();
            if starts.len() >= RESUME_LIMIT || inner.closed {
                let count = starts.len();
                inner.resumed.insert(name.into(), starts);
                event_log::emit("controller", "resume_skipped", None, json!({"routine": name, "cause": cause,
                    "why": if inner.closed { "closed" } else { "limit" }, "starts": count}));
                return;
            }
            let attempt = starts.len() + 1;
            inner.resumed.insert(name.into(), [starts, vec![now]].concat());
            let stop = Arc::new(Event::new());
            inner.resuming.insert(name.into(), stop.clone());
            (stop, attempt)
        };
        event_log::emit("controller", "resume_planned", None, json!({"routine": name, "cause": cause, "attempt": attempt}));
        let (controller, name, cause) = (self.clone(), name.to_string(), cause.to_string());
        let _ = std::thread::Builder::new().name(format!("resume-{name}")).spawn(move || {
            let in_front = match &controller.runner {
                Some(runner) if runner.has("bring_game_forward") => runner.bring_game_forward(&stop),
                _ => true,
            };
            {
                let mut inner = controller.lock();
                if inner.resuming.get(&name).is_some_and(|e| Arc::ptr_eq(e, &stop)) {
                    inner.resuming.shift_remove(&name);
                }
            }
            if stop.is_set() {
                event_log::emit("controller", "resume_skipped", None, json!({"routine": name, "cause": cause, "why": "stopped"}));
                return;
            }
            if !in_front {
                event_log::emit("controller", "resume_skipped", None, json!({"routine": name, "cause": cause, "why": "game_not_in_front"}));
                return;
            }
            let Ok(reply) = controller.start_action(&name, Some(&request)) else { return };
            let accepted = reply["accepted"] == json!(true);
            event_log::emit("controller", if accepted { "resumed" } else { "resume_skipped" }, None,
                json!({"routine": name, "cause": cause, "why": if accepted { Value::Null } else { reply["reason"].clone() }}));
        });
    }

    fn run_toggle(self: &Arc<Self>, context: Value, assessment: Value, stop: Arc<Event>) {
        let Err(exc) = self.toggle_loop(&context, &assessment, &stop) else { return };
        let (own, reason) = {
            let mut inner = self.lock();
            if stop.is_set() || !Arc::ptr_eq(&stop, &inner.toggle_stop) {
                return;
            }
            inner.toggle.stop();
            stop.set();
            let reason = format!("selected_scan_driver_failed: {}", exc.described());
            inner.toggle_progress = Some(ScanToggleDecision::new("blocked", &reason));
            inner.last.insert("auto_scan_selected".into(),
                json!({"state": "blocked", "phase": "blocked", "error": reason}).as_object().unwrap().clone());
            let own = inner.job.as_ref().filter(|j| j.name == "auto_scan_selected").cloned();
            if let Some(job) = &own {
                job.live().driver_error = Some(reason.clone());
            }
            (own.is_some(), reason)
        };
        if own {
            self.stop_action("auto_scan_selected", false, None, Some(&reason));
        }
    }

    /// Intention observation owns no input; each guarded Z takes a lease.
    fn toggle_loop(self: &Arc<Self>, context: &Value, assessment: &Value, stop: &Arc<Event>) -> Result<(), Exception> {
        let handover = self.lock().focus_handover.clone();
        if let Some(handover) = handover && !stop.is_set() {
            let focus = handover("start")?;
            self.lock().toggle_focus = Some(focus);
        }
        while !stop.wait(Some(0.1)) {
            let snapshot = self.provide()?;
            let track = match (&snapshot, &self.selection_track_provider) {
                (Some(snapshot), Some(provider)) => provider(snapshot)?,
                (Some(_), None) => return Err(Exception::new("TypeError", "'NoneType' object is not callable")),
                (None, _) => None,
            };
            let marker = snapshot.as_ref().and_then(|s| s.fields.get("selected_marker_scan_state")
                .filter(|m| m.valid && m.observed_at == s.acquired_at).map(|m| m.value.clone()));
            let marker_state = marker.as_ref().and_then(Value::as_str)
                .filter(|m| ["unknown", "unscanned", "scanned"].contains(m)).unwrap_or("unknown");
            let mut inner = self.lock();
            if inner.closed || !inner.toggle.enabled || stop.is_set() || !Arc::ptr_eq(stop, &inner.toggle_stop) {
                break;
            }
            let now = self.now();
            let decision = inner.toggle.evaluate(snapshot.as_deref(), track.as_ref(), marker_state, now)?;
            inner.toggle_progress = Some(decision.clone());
            if decision.action != "scan" {
                continue;
            }
            let request_id = decision.request_id.clone();
            let Some(snapshot) = snapshot.filter(|s| inner.job.is_none() && &s.context().plain() == context) else {
                inner.toggle.record_result(request_id.as_deref(), false, false)?;
                continue;
            };
            let Ok(pin) = target_reading(Some(&snapshot), self.now(), false, false, true) else {
                inner.toggle.record_result(request_id.as_deref(), false, false)?;
                continue;
            };
            let job = self.new_job("auto_scan_selected", Some("scan_flying"), Some(pin), assessment.clone(),
                                   snapshot.acquired_at + 15.0, false, request_id, None);
            inner.job = Some(job.clone());
            self.launch(&job, "manual-selected-scan-action");
        }
        Ok(())
    }

    pub fn close_map(&self) -> Result<Value, Exception> {
        if !self.runner.as_ref().is_some_and(|r| r.has("close_map")) {
            return Ok(json!({"accepted": false, "reason": "close_map_unavailable"}));
        }
        let mut inner = self.lock();
        if inner.closed {
            return Ok(json!({"accepted": false, "reason": "controller_closed"}));
        }
        if inner.job.is_some() || inner.toggle.enabled || alive(&inner.toggle_thread) {
            return Ok(json!({"accepted": false, "reason": "close_map_input_busy"}));
        }
        let mut reason = (self.activation_ready)();
        if reason.is_some() && let Some(capability) = &self.focus_handover_capability {
            capability("close_map")?;
            reason = (self.activation_ready)();
        }
        if let Some(reason) = reason.filter(|r| r != "fresh_stopped_scene_required") {
            return Ok(json!({"accepted": false, "reason": reason}));
        }
        inner.tokens.clear();
        self.runner.as_ref().unwrap().close_map()
    }

    pub fn stop_movement(self: &Arc<Self>) -> Result<Value, Exception> {
        if !self.runner.as_ref().is_some_and(|r| r.has("stop_movement")) {
            return Ok(json!({"accepted": false, "reason": "stop_movement_unavailable"}));
        }
        let navigation = {
            let mut inner = self.lock();
            if inner.closed {
                return Ok(json!({"accepted": false, "reason": "controller_closed"}));
            }
            let job = inner.job.clone();
            if let Some(job) = job.filter(|j| NAVIGATION_ROUTINES.contains(&j.name.as_str()) && j.live().state != "faulted") {
                job.name.clone()
            } else if inner.job.is_some() || inner.toggle.enabled || alive(&inner.toggle_thread) {
                return Ok(json!({"accepted": false, "reason": "stop_movement_input_busy"}));
            } else {
                // Braking is an explicit manual action.
                let mut reason = (self.activation_ready)();
                if reason.is_some() && let Some(capability) = &self.focus_handover_capability {
                    capability("stop_movement")?;
                    reason = (self.activation_ready)();
                }
                if let Some(reason) = reason {
                    return Ok(json!({"accepted": false, "reason": reason}));
                }
                inner.tokens.clear();
                return self.runner.as_ref().unwrap().stop_movement();
            }
        };
        // The navigation routine owns throttle and already brakes on cancellation.
        let result = self.stop_action(&navigation, true, Some("stop movement"), None);
        let accepted = result["accepted"] == json!(true);
        Ok(json!({"accepted": accepted, "reason": if accepted { json!("stopping_navigation") } else { result["reason"].clone() }}))
    }

    /// The user's stop (`source`: panel switch, F9, cli, ...), or Wingman's own with its cause (`auto`).
    pub fn stop_action(self: &Arc<Self>, name: &str, focus_requested: bool, source: Option<&str>, auto: Option<&str>) -> Value {
        if routine(name).is_none() {
            return reply(false, "unknown_routine", self.actions_snapshot());
        }
        let (job, rejected, state) = {
            let mut inner = self.lock();
            if let Some(resuming) = inner.resuming.shift_remove(name) {
                resuming.set();
            }
            if name == "auto_scan_selected" {
                inner.toggle.stop();
                inner.toggle_stop.set();
            }
            let mut job = inner.job.clone();
            if VISIBLE_SCANS.contains(&name) && !job.as_ref().is_some_and(|j| j.name == name) {
                job = None;
            }
            let rejected = job.as_ref().is_some_and(|j| j.name != name);
            if !rejected && let Some(job) = &job {
                let mut live = job.live();
                if live.state != "faulted" {
                    live.state = "stopping".into();
                }
                job.stop.set();
            }
            let state = job.as_ref().map(|j| j.live().state.clone());
            (job, rejected, state)
        };
        let text = match auto {
            Some(auto) => format!("{}{auto}", event_log::AUTO_STOP),
            None => format!("{}{}", event_log::USER_STOP, source.unwrap_or("unknown")),
        };
        event_log::emit("controller", "stop_requested", job.as_ref().map(|j| j.id.as_str()), json!({"routine": name,
            "stop": if auto.is_some() { "auto" } else { "manual" }, "source": text, "owner": job.as_ref().map(|j| j.name.clone()),
            "accepted": !rejected, "state": state}));
        if rejected {
            return reply(false, "different_input_owner_active", self.actions_snapshot());
        }
        if let Some(job) = &job {
            let handover = self.lock().focus_handover.clone();
            if focus_requested && let Some(handover) = handover {
                let given = handover("cancel").unwrap_or_else(|exc| json!({"accepted": false, "reason": exc.message}));
                job.live().focus_handover = Some(given);
            }
            if (self.activation_ready)().is_some() {
                job.live().waiting_for = Some("waiting_for_game_focus_and_image_verified_stop".into());
            }
            if let Err(exc) = request_stop(&job.cancel, &text) {
                return reply(false, &format!("cancel_file_write_failed: {exc}"), self.actions_snapshot());
            }
        }
        let draining = name == "auto_scan_selected" && self.toggle_thread_alive();
        reply(true, if job.is_some() || draining { "stopping" } else { "already_idle" }, self.actions_snapshot())
    }

    pub fn close(self: &Arc<Self>, timeout: f64, reason: Option<&str>) -> bool {
        let job = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.toggle.stop();
            inner.toggle_stop.set();
            inner.job.clone()
        };
        event_log::emit("controller", "controller_closed", job.as_ref().map(|j| j.id.as_str()),
                        json!({"reason": reason, "owner": job.as_ref().map(|j| j.name.clone())}));
        if let Some(job) = &job {
            let cause = format!("dashboard closing{}", reason.map_or(String::new(), |r| format!(": {r}")));
            self.stop_action(&job.name, false, None, Some(&cause));
            join_within(&job.thread, timeout);
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout.clamp(0.0, 2.0));
        while self.toggle_thread_alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.actions_snapshot()["ownership"]["owner"].is_null() && !self.toggle_thread_alive()
    }
}

/// `datetime.now(timezone.utc).isoformat()`.
fn utc_isoformat() -> String {
    let now = chrono::Utc::now();
    let micros = now.timestamp_subsec_micros();
    let base = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    if micros == 0 { format!("{base}+00:00") } else { format!("{base}.{micros:06}+00:00") }
}
