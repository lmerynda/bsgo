//! NPC fight loop on squad targets: select a squadmate's target, weapons on while it lives (`npc_fight.py`).
//!
//! The game no longer selects the next enemy on X, so targets come from the squad: each
//! squadmate with a target shows a crosshair button by their squad card, and clicking it
//! selects that same target. The loop reads the buttons from a fresh image and clicks them
//! in squad order, judging the target card after each click, and fights the first target
//! within `max_range` that is not an asteroid; the remaining squadmates are not tried. Each
//! next button is clicked only if the image judged after the previous click still shows it,
//! since a click on empty space would steer the ship.
//!
//! Weapons stay on for the whole target (the user: "we should not be flipping weapons off
//! after every single firing"). G (guns and lasers) and F (rockets) are toggles, so the
//! loop reads their state off the weapon slots' white outline (`weapon_slots`) and presses
//! a key only to change it: on when a target is chosen or the game dropped it mid-fight,
//! off only when a target is given up alive (no damage for `stall_seconds`, out of range,
//! HP unreadable, switched) or the run ends. A target that dies stops the weapons in the
//! game itself; nothing is pressed then. Which slots are guns and which rockets comes from
//! the loadout (`gun_slots`, `rocket_slots`); without it the loop keeps its own on/off
//! record of each toggle.
//!
//! After a target is given up without dying the next pass starts at the squadmate after
//! it, so one undamageable target cannot hold the loop. The shared auto-repair
//! (`auto_repair`) runs on every look when its switch is on.
//!
//! Every key and click waits a random `gap` (default 100-500 ms) after the previous input.
//! The native dispatcher requires the exact game window in the foreground for every input;
//! stop, F8 pause, focus loss or a refused key end the loop, and a stop still lets the
//! off-press of each weapon that is on through.
//!
//! Deviations: keyword arguments are `NpcFightOptions`; `gap`/`delay` are `(f64, f64)` pairs (a
//! non-pair such as "1-2" cannot be passed); `stall_seconds` is always a float in the status;
//! `guns_state` is a shared `AtomicBool` (Python's `{"on": ...}` dict); `slot_states` is the
//! reader the loop calls (tests swap it where Python patched `weapon_slots.slot_states`); the
//! result is a typed `FightResult` written out in Python's key order. The Combat Log switch
//! and the last look of `RewardLog.summary` read the untapped frame (Python offered that same
//! image to the log first; `switch` and `summary` read it again, so the counts are the same).

use crate::ammo_restock::Rng;
use crate::auto_repair::AutoRepair;
use crate::combat_log::{Click, RewardLog};
use crate::diagnostics::{self, DiagnosticRun, Deliveries, InputRequests, Settings};
use crate::event_log;
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::{BackendOptions, Context, Journal, RecordingInputBackend};
use crate::npc_stats::RunRecorder;
use crate::pyjson::{float, round_int, round_to};
use crate::ship::{Dispatcher, Frame, HudWatch, Observe, Ship, input_error, resolve};
use crate::state::Snapshot;
use crate::weapon_slots::SlotState;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Number, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

pub const KEYS: [&str; 2] = ["G", "F"];
/// A target given up without dying: weapons off, and the next pass starts after its squadmate.
pub const ROTATE_AFTER: [&str; 3] = ["no_damage", "unreadable", "out_of_range"];

/// The run's frame source: an image, None when there is none to read.
pub type FrameFn = Arc<dyn Fn() -> Result<Option<RgbImage>, Exception> + Send + Sync>;
pub type SlotStatesFn = Arc<dyn Fn(&RgbImage, f64) -> BTreeMap<u8, SlotState> + Send + Sync>;
/// `dispatcher_factory(backend, journal)`.
pub type DispatcherFactory =
    Box<dyn FnOnce(Arc<RecordingInputBackend>, Arc<dyn Journal>) -> Result<Arc<dyn Dispatcher>, Exception> + Send>;
pub type Check = Arc<dyn Fn() -> bool + Send + Sync>;

fn monotonic() -> f64 {
    crate::clock::monotonic()
}

fn sleep(seconds: f64) {
    if seconds > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `run_npc_fight(...)`'s keyword arguments, with Python's defaults.
pub struct NpcFightOptions {
    pub dispatcher_factory: DispatcherFactory,
    pub configuration: Map<String, Value>,
    pub profile: String,
    pub frame_size: (u32, u32),
    pub cancel_file: PathBuf,
    pub observe: Option<Observe>,
    pub scope: String,
    pub gap: (f64, f64),
    pub delay: (f64, f64),
    pub rng: Option<Rng>,
    pub delivery_timeout: f64,
    pub guns_state: Option<Arc<AtomicBool>>,
    pub frame: Option<FrameFn>,
    pub gun_slots: Vec<u8>,
    pub rocket_slots: Vec<u8>,
    /// An int or a float, as the caller gave it (it is written out as given).
    pub max_range: Number,
    pub confirm_timeout: f64,
    pub settle: f64,
    pub stall_seconds: f64,
    pub stats_directory: Option<PathBuf>,
    pub repair_enabled: Check,
    pub repair_at: f64,
    pub repair_wait: f64,
    pub focused: Option<Check>,
    pub focus_wait: f64,
    pub slot_states: SlotStatesFn,
}

impl NpcFightOptions {
    pub fn new(dispatcher_factory: DispatcherFactory, configuration: Map<String, Value>, profile: &str, frame_size: (u32, u32),
               cancel_file: impl Into<PathBuf>, observe: Option<Observe>) -> Self {
        NpcFightOptions {
            dispatcher_factory, configuration, profile: profile.into(), frame_size, cancel_file: cancel_file.into(), observe,
            scope: "native".into(), gap: (0.1, 0.5), delay: (1.0, 2.0), rng: None, delivery_timeout: 1.5, guns_state: None,
            frame: None, gun_slots: Vec::new(), rocket_slots: Vec::new(), max_range: Number::from(2500),
            confirm_timeout: 1.5, settle: 0.15, stall_seconds: 8.0, stats_directory: None,
            repair_enabled: Arc::new(|| true), repair_at: 1000.0, repair_wait: 60.0, focused: None, focus_wait: 300.0,
            slot_states: Arc::new(crate::weapon_slots::slot_states),
        }
    }
}

fn window(value: (f64, f64), name: &str, low: f64, high: f64) -> Result<(f64, f64), Exception> {
    let (a, b) = value;
    if !(a.is_finite() && b.is_finite() && low <= a && a <= b && b <= high) {
        return Err(Exception::value(name));
    }
    Ok((a, b))
}

/// A Python truth test of a JSON value.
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

/// An int or float (never a bool) as f64.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|_| value.is_number())
}

/// Python `a == b` for card values: 2000 == 2000.0.
fn same(a: &Value, b: &Value) -> bool {
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// `f"{int(x):,}"`.
fn grouped(value: f64) -> String {
    let n = value.trunc() as i64;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// `"Kind: message"` strings from shared helpers, as the exception they stand for.
fn raised(error: String, kind: &str) -> Exception {
    if let Some((head, tail)) = error.split_once(": ")
        && head.ends_with("Error") && head.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Exception::new(head, tail);
    }
    Exception::new(kind, error)
}

/// `event_log.error` writes `f"{type(exc).__name__}: {exc}"`.
#[derive(Debug)]
struct Described<'a>(&'a Exception);

impl std::fmt::Display for Described<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.described())
    }
}

impl std::error::Error for Described<'_> {}

/// `journal=diagnostic.journal`.
struct TraceSink(Arc<DiagnosticRun>);

impl Journal for TraceSink {
    fn submit(&self, event: Value) -> Result<bool, String> {
        Ok(self.0.journal.submit(&event))
    }
}

/// `diagnostic.attach(backend=backend)`.
struct Requests(Arc<RecordingInputBackend>);

impl InputRequests for Requests {
    fn records(&self) -> Vec<Value> {
        self.0.records().iter().map(|r| r.to_value()).collect()
    }
    fn pending_requests(&self) -> u64 {
        self.0.pending_requests() as u64
    }
    fn history_stats(&self) -> Value {
        self.0.history_stats()
    }
}

/// `diagnostic.attach_dispatcher(dispatcher)`.
struct Delivered(Arc<dyn Dispatcher>);

impl Deliveries for Delivered {
    fn deliveries(&self) -> Result<Vec<Value>, String> {
        Ok(self.0.deliveries().iter().map(|r| r.to_value()).collect())
    }
}

/// What `fresh` found: a stop, no healthy image in time, or one.
/// A verdict, and the image it was judged on.
type Judged = (Map<String, Value>, Option<Arc<Snapshot>>);

enum Look {
    Stopped,
    Missing,
    Seen(Arc<Snapshot>),
}

/// One target being fought: `{"max", "best", "hp", "drop_at", "unreadable"}`.
#[derive(Debug, Clone)]
struct Engaged {
    max: Value,
    best: Value,
    hp: Value,
    drop_at: f64,
    unreadable: i64,
}

impl Engaged {
    fn plain(&self) -> Value {
        json!({"max": self.max, "best": self.best, "hp": self.hp, "drop_at": float(self.drop_at), "unreadable": self.unreadable})
    }
}

/// The run's `result` dict.
#[derive(Debug, Clone)]
pub struct FightResult {
    pub state: String,
    pub reason: String,
    pub cycles: i64,
    pub presses: IndexMap<String, i64>,
    pub clicks: i64,
    pub guns_left_on: bool,
    pub rockets_left_on: bool,
    pub cancel_requested: bool,
    pub fired: i64,
    pub skipped: IndexMap<String, i64>,
    pub last_target: Option<Map<String, Value>>,
    pub kills: i64,
    pub outcomes: IndexMap<String, i64>,
    engaged: Option<Engaged>,
    pub last_outcome: Option<String>,
    pub repairs: u64,
    pub weapons: Option<[bool; 2]>,
}

impl FightResult {
    fn new() -> Self {
        FightResult { state: "blocked".into(), reason: "not_started".into(), cycles: 0,
                      presses: KEYS.iter().map(|k| (k.to_string(), 0)).collect(), clicks: 0, guns_left_on: false,
                      rockets_left_on: false, cancel_requested: false, fired: 0, skipped: IndexMap::new(), last_target: None,
                      kills: 0, outcomes: IndexMap::new(), engaged: None, last_outcome: None, repairs: 0, weapons: None }
    }

    fn weapons_plain(&self) -> Value {
        self.weapons.map_or(Value::Null, |[g, f]| json!({"G": g, "F": f}))
    }

    pub fn plain(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("state".into(), json!(self.state));
        map.insert("reason".into(), json!(self.reason));
        map.insert("cycles".into(), json!(self.cycles));
        map.insert("presses".into(), counts(&self.presses));
        map.insert("clicks".into(), json!(self.clicks));
        map.insert("guns_left_on".into(), json!(self.guns_left_on));
        map.insert("rockets_left_on".into(), json!(self.rockets_left_on));
        map.insert("cancel_requested".into(), json!(self.cancel_requested));
        map.insert("fired".into(), json!(self.fired));
        map.insert("skipped".into(), counts(&self.skipped));
        map.insert("last_target".into(), self.last_target.clone().map_or(Value::Null, Value::Object));
        map.insert("kills".into(), json!(self.kills));
        map.insert("outcomes".into(), counts(&self.outcomes));
        map.insert("engaged".into(), self.engaged.as_ref().map_or(Value::Null, Engaged::plain));
        map.insert("last_outcome".into(), json!(self.last_outcome));
        map.insert("repairs".into(), json!(self.repairs));
        map.insert("weapons".into(), self.weapons_plain());
        map.insert("unverified".into(), json!(["target_kind", "target_hostility", "hits", "kills"]));
        map
    }
}

struct Fight {
    gap: (f64, f64),
    delay: (f64, f64),
    max_range: f64,
    max_range_value: Value,
    confirm_timeout: f64,
    settle: f64,
    stall_seconds: f64,
    delivery_timeout: f64,
    focus_wait: f64,
    frame_size: (u32, u32),
    cancel_path: PathBuf,
    observe: Observe,
    frame: Option<FrameFn>,
    groups: [Vec<u8>; 2],
    slot_states: SlotStatesFn,
    focused: Option<Check>,
    diagnostic: Arc<DiagnosticRun>,
    backend: Arc<RecordingInputBackend>,
    dispatcher: OnceLock<Arc<dyn Dispatcher>>,
    weapons_on: Arc<Mutex<BTreeSet<String>>>,
    guns_state: Arc<AtomicBool>,
    last_input: Mutex<f64>,
    rng: Mutex<Rng>,
    result: Mutex<FightResult>,
    /// The last step and decision reason published.
    logged: Mutex<(Option<String>, Option<Value>)>,
    recorder: Mutex<Option<RunRecorder>>,
    repair: Mutex<AutoRepair>,
    started: f64,
}

fn canceled_at(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

impl Fight {
    fn canceled(&self) -> bool {
        canceled_at(&self.cancel_path)
    }

    fn dispatcher_error(&self) -> Option<String> {
        self.dispatcher.get().and_then(|d| d.error())
    }

    fn uniform(&self, (a, b): (f64, f64)) -> f64 {
        lock(&self.rng).uniform(a, b)
    }

    fn counters(&self) -> Map<String, Value> {
        let r = lock(&self.result);
        let mut map = Map::new();
        map.insert("kills".into(), json!(r.kills));
        map.insert("bursts".into(), json!(r.cycles));
        map.insert("engaged".into(), json!(r.fired));
        map.insert("skipped".into(), json!(r.skipped.values().sum::<i64>()));
        map
    }

    /// Sleep in short steps; true when the loop must end.
    fn wait(&self, seconds: f64) -> bool {
        let until = monotonic() + seconds;
        loop {
            let remaining = until - monotonic();
            if remaining <= 0.0 {
                break;
            }
            if self.canceled() || self.dispatcher_error().is_some() {
                return true;
            }
            sleep(remaining.min(0.05));
        }
        self.canceled() || self.dispatcher_error().is_some()
    }

    /// When `last` was delivered, once `first` was injected; an error otherwise.
    fn delivered(&self, first: u64, last: u64, label: &str) -> Result<f64, Exception> {
        let dispatcher = self.dispatcher.get()
            .ok_or_else(|| Exception::new("AttributeError", "'NoneType' object has no attribute 'deliveries'"))?;
        let deadline = monotonic() + self.delivery_timeout;
        while monotonic() < deadline {
            let done: BTreeMap<u64, _> = dispatcher.deliveries().into_iter()
                .filter_map(|row| row.request_sequence.map(|s| (s, row))).collect();
            if let Some(error) = dispatcher.error() {
                return Err(Exception::runtime(error));
            }
            if let (Some(head), Some(tail)) = (done.get(&first), done.get(&last)) {
                if head.outcome != "injected" {
                    return Err(Exception::runtime(format!("{label}_not_delivered: {}", head.outcome)));
                }
                *lock(&self.last_input) = tail.at;
                return Ok(tail.at);
            }
            sleep(0.01);
        }
        Err(Exception::runtime(format!("{label}_delivery_timeout")))
    }

    /// Inputs and captures need the game in front: `focused()` brings it back when it can.
    /// Live, a lost focus ended the run ("Target window is not foreground").
    fn in_front(&self, cleanup: bool) -> Result<(), Exception> {
        let Some(focused) = &self.focused else { return Ok(()) };
        if focused() {
            return Ok(());
        }
        let until = monotonic() + self.focus_wait;
        while monotonic() < until && (cleanup || !self.canceled()) {
            self.diagnostic.update_execution(Update { phase: Some("fighting".into()),
                processing: Some("Bringing the game back to the front".into()), ..Update::default() });
            sleep(0.5);
            if focused() {
                sleep(0.5); // let the window settle in front before input
                return Ok(());
            }
        }
        if !self.canceled() && !cleanup {
            return Err(Exception::runtime("game_window_not_in_front"));
        }
        Ok(())
    }

    /// A random gap since the previous input; short, so a stop waits it out.
    fn pace(&self) -> Result<(), Exception> {
        let gap = self.uniform(self.gap);
        let last = *lock(&self.last_input);
        sleep((last + gap - monotonic()).max(0.0));
        let cleanup = !lock(&self.weapons_on).is_empty() && self.canceled();
        self.in_front(cleanup)
    }

    fn press(&self, key: &str) -> Result<f64, Exception> {
        self.pace()?;
        let context = Context { reason: format!("npc_fight_{}", key.to_lowercase()), ..Context::default() };
        let (down, up) = self.backend.press_key(key, &context).map_err(input_error)?;
        let at = self.delivered(down.sequence, up.sequence, key)?;
        *lock(&self.result).presses.entry(key.to_string()).or_insert(0) += 1;
        Ok(at)
    }

    fn click(&self, (x, y): (i64, i64), reason: &str) -> Result<f64, Exception> {
        self.pace()?;
        let context = Context { reason: reason.into(), ..Context::default() };
        let record = self.backend.click_mouse(x, y, "left", &context).map_err(input_error)?;
        let label = if reason == "npc_fight_squad_target" { "squad_click" } else { reason };
        let at = self.delivered(record.sequence, record.sequence, label)?;
        lock(&self.result).clicks += 1;
        Ok(at)
    }

    /// The first healthy observation captured after `after`; never an older one.
    fn fresh(&self, after: f64) -> Look {
        let deadline = monotonic() + self.confirm_timeout;
        while monotonic() < deadline {
            if self.canceled() {
                return Look::Stopped;
            }
            if let Ok(Some(snapshot)) = (self.observe)()
                && snapshot.healthy && snapshot.acquired_at > after + self.settle {
                return Look::Seen(snapshot);
            }
            sleep(0.05);
        }
        Look::Missing
    }

    fn card(snapshot: &Snapshot) -> Option<Map<String, Value>> {
        Ship::field(Some(snapshot), "selected_target").and_then(|v| v.as_object().cloned())
    }

    fn scale_of(snapshot: Option<&Snapshot>) -> Option<f64> {
        Ship::field(snapshot, "hud_scale").and_then(|v| v.get("scale").and_then(number)).filter(|s| *s != 0.0)
    }

    fn rescaled(snapshot: &Snapshot) -> bool {
        Ship::field(Some(snapshot), "hud_layout").is_some_and(|v| v.get("status") == Some(&json!("mismatch")))
    }

    /// Squadmates' target buttons in this image as (slot, point), or None when the panel is unreadable.
    fn squad(snapshot: &Snapshot) -> Option<Vec<(i64, (i64, i64))>> {
        let value = Ship::field(Some(snapshot), "squad_targets")?;
        let value = value.as_object()?;
        if value.get("reason").is_some_and(truthy) {
            return None;
        }
        let buttons = value.get("buttons").and_then(Value::as_array).cloned().unwrap_or_default();
        Some(buttons.iter().filter_map(|b| {
            let point = b.get("point")?;
            Some((b.get("slot")?.as_i64()?, (number(&point[0])? as i64, number(&point[1])? as i64)))
        }).collect())
    }

    fn has_groups(&self) -> bool {
        self.groups.iter().any(|g| !g.is_empty())
    }

    /// Per key, whether its weapons fire: the slots' white outline in a fresh capture, else
    /// this loop's own record (no loadout or no capture).
    fn firing(&self, snapshot: Option<&Snapshot>) -> Result<[bool; 2], Exception> {
        let mut state = {
            let on = lock(&self.weapons_on);
            [on.contains(KEYS[0]), on.contains(KEYS[1])]
        };
        let Some(frame) = &self.frame else { return Ok(state) };
        if !self.has_groups() {
            return Ok(state);
        }
        self.in_front(self.canceled())?;
        let Some(image) = frame()? else { return Ok(state) };
        // 2160 px at the 1.3025 4K HUD.
        let scale = Self::scale_of(snapshot).unwrap_or(image.height() as f64 / 1658.0);
        let slots = (self.slot_states)(&image, scale);
        for (index, keys) in self.groups.iter().enumerate() {
            if !keys.is_empty() {
                state[index] = keys.iter().any(|slot| slots.get(slot).is_some_and(|s| s.active));
            }
        }
        lock(&self.result).weapons = Some(state);
        Ok(state)
    }

    /// Press G and F only where their state differs from `on`; the presses made.
    fn weapons(&self, snapshot: Option<&Snapshot>, on: bool) -> Result<Vec<&'static str>, Exception> {
        let state = self.firing(snapshot)?;
        let mut pressed = Vec::new();
        for (index, key) in KEYS.iter().enumerate() {
            if state[index] == on {
                if on {
                    lock(&self.weapons_on).insert(key.to_string());
                } else {
                    lock(&self.weapons_on).remove(*key);
                }
                continue;
            }
            if on {
                if self.canceled() {
                    break;
                }
                lock(&self.weapons_on).insert(key.to_string());
            }
            self.press(key)?;
            pressed.push(*key);
            if !on {
                lock(&self.weapons_on).remove(*key);
            }
        }
        self.guns_state.store(!lock(&self.weapons_on).is_empty(), Ordering::SeqCst);
        Ok(pressed)
    }

    fn repair_check(&self, snapshot: Option<&Snapshot>) -> Result<(), Exception> {
        let Some(snapshot) = snapshot else { return Ok(()) };
        let hull = Ship::field(Some(snapshot), "hull_current").unwrap_or(Value::Null);
        let maximum = Ship::field(Some(snapshot), "hull_max").unwrap_or(Value::Null);
        let mut failed = None;
        let frame_size = self.frame_size;
        let mut repair = lock(&self.repair);
        let used = repair.check(&hull, &maximum, Self::scale_of(Some(snapshot)), monotonic(), &mut || frame_size,
            &mut |x, y| if let Err(exc) = self.click((x, y), "npc_fight_repair") { failed = Some(exc) },
            &mut |_kind, _detail| {});
        if let Some(exc) = failed {
            return Err(exc);
        }
        if used {
            lock(&self.result).repairs = repair.count;
        }
        Ok(())
    }

    /// Judge the first healthy image captured after selecting; also return that image.
    fn confirm(&self, after: f64) -> Judged {
        match self.fresh(after) {
            Look::Stopped => (verdict(false, "stopped"), None),
            Look::Missing => (verdict(false, "no_fresh_image"), None),
            Look::Seen(snapshot) => (self.judge_selection(&snapshot), Some(snapshot)),
        }
    }

    fn judge_selection(&self, snapshot: &Snapshot) -> Map<String, Value> {
        let target = Self::card(snapshot).unwrap_or_default();
        let get = |name: &str| target.get(name).cloned().unwrap_or(Value::Null);
        let asteroid = Ship::field(Some(snapshot), "asteroid_selected");
        let distance = Ship::field(Some(snapshot), "distance").unwrap_or_else(|| get("distance"));
        let mut row = Map::new();
        row.insert("sequence".into(), json!(snapshot.sequence));
        row.insert("distance".into(), distance.clone());
        row.insert("hp".into(), get("current_hp"));
        row.insert("max_hp".into(), get("max_hp"));
        row.insert("card".into(), json!(snapshot.fields.contains_key("selected_target")));
        let reason = if asteroid == Some(json!(true)) || get("kind") == json!("asteroid") {
            "asteroid_selected"
        } else if !number(&distance).is_some_and(|d| d > 0.0) {
            // A rescaled in-game HUD hides every reading; say so, not "no target".
            if Self::rescaled(snapshot) { "hud_layout_mismatch" } else { "no_target" }
        } else if number(&distance).unwrap() > self.max_range {
            "out_of_range"
        } else if same(&get("current_hp"), &json!(0)) {
            "dead" // a squadmate's button can outlive its kill
        } else {
            row.insert("fire".into(), json!(true));
            row.insert("reason".into(), json!("target_in_range"));
            return row;
        };
        row.insert("fire".into(), json!(false));
        row.insert("reason".into(), json!(reason));
        row
    }

    /// Click squadmates' target buttons in squad order until one target is in range.
    fn pick_squad_target(&self, snapshot: Option<Arc<Snapshot>>, resume_after: Option<i64>)
                         -> Result<Judged, Exception> {
        let Some(mut snapshot) = snapshot else { return Ok((verdict(false, "no_fresh_image"), None)) };
        let Some(buttons) = Self::squad(&snapshot) else {
            let reason = if Self::rescaled(&snapshot) { "hud_layout_mismatch" } else { "squad_unreadable" };
            return Ok((verdict(false, reason), None));
        };
        if buttons.is_empty() {
            return Ok((verdict(false, "no_squad_targets"), None));
        }
        self.publish("check", None);
        let mut order: Vec<i64> = buttons.iter().map(|b| b.0).collect();
        order.sort();
        if let Some(after) = resume_after {
            let (later, earlier): (Vec<i64>, Vec<i64>) = order.iter().partition(|slot| **slot > after);
            order = later.into_iter().chain(earlier).collect();
        }
        let mut tried: Vec<Value> = Vec::new();
        for slot in order {
            // Click only a button the newest judged image still shows.
            let Some(button) = Self::squad(&snapshot).unwrap_or_default().into_iter().find(|b| b.0 == slot) else {
                tried.push(json!({"slot": slot, "reason": "button_gone"}));
                continue;
            };
            if self.canceled() {
                return Ok((verdict(false, "stopped"), None));
            }
            let at = self.click(button.1, "npc_fight_squad_target")?;
            let (mut judged_verdict, judged) = self.confirm(at);
            judged_verdict.insert("slot".into(), json!(slot));
            let reason = judged_verdict["reason"].clone();
            if judged_verdict["fire"] == json!(true) || reason == json!("stopped") {
                judged_verdict.insert("tried".into(), Value::Array(tried));
                return Ok((judged_verdict, judged));
            }
            let distance = judged_verdict.get("distance").cloned().unwrap_or(Value::Null);
            tried.push(json!({"slot": slot, "reason": reason, "distance": distance}));
            match judged {
                None => break, // no newer image to check the remaining buttons on
                Some(judged) => snapshot = judged,
            }
        }
        let distance = tried.last().map_or(Value::Null, |row| row.get("distance").cloned().unwrap_or(Value::Null));
        let mut out = verdict(false, "no_squad_target_in_range");
        out.insert("card".into(), json!(false));
        out.insert("tried".into(), Value::Array(tried));
        out.insert("distance".into(), distance);
        Ok((out, None))
    }

    /// Keep fighting one target while its HP drops; otherwise say why to move on.
    fn judge(&self, snapshot: Option<&Snapshot>, engaged: &mut Engaged) -> &'static str {
        let now = monotonic();
        let stalled = now - engaged.drop_at > self.stall_seconds;
        let Some(snapshot) = snapshot else {
            engaged.unreadable += 1;
            return if engaged.unreadable >= 4 { "unreadable" } else if stalled { "no_damage" } else { "keep" };
        };
        let target = Self::card(snapshot).unwrap_or_default();
        let get = |name: &str| target.get(name).cloned().unwrap_or(Value::Null);
        let distance = match get("distance") {
            Value::Null => Ship::field(Some(snapshot), "distance").unwrap_or(Value::Null),
            value => value,
        };
        if get("present") != json!(true) && distance.is_null() {
            return "gone";
        }
        if get("kind") == json!("asteroid") {
            return "switched";
        }
        if number(&distance).is_some_and(|d| d > self.max_range) {
            return "out_of_range";
        }
        let (hp, maximum) = (get("current_hp"), get("max_hp"));
        if hp.is_null() || maximum.is_null() {
            engaged.unreadable += 1;
            let limit = if engaged.max.is_null() { 2 } else { 4 };
            return if engaged.unreadable >= limit { "unreadable" } else if stalled { "no_damage" } else { "keep" };
        }
        engaged.unreadable = 0;
        engaged.hp = hp.clone();
        if engaged.max.is_null() {
            (engaged.max, engaged.best, engaged.drop_at) = (maximum, hp.clone(), now);
        } else if !same(&maximum, &engaged.max) {
            return "switched";
        }
        if same(&hp, &json!(0)) {
            return "killed";
        }
        if let (Some(h), Some(b)) = (number(&hp), number(&engaged.best))
            && h < b {
            (engaged.best, engaged.drop_at) = (hp, now);
        }
        if now - engaged.drop_at > self.stall_seconds { "no_damage" } else { "keep" }
    }

    /// One status update per step, so no field is wiped by a later one.
    fn publish(&self, step: &str, verdict: Option<&Map<String, Value>>) {
        {
            let mut logged = lock(&self.logged);
            if logged.0.as_deref() != Some(step) {
                event_log::emit("npc_fight", "state", None, json!({"state": step, "previous": logged.0}));
                logged.0 = Some(step.to_string());
            }
            if let Some(verdict) = verdict {
                let fire = verdict.get("fire").is_some_and(truthy);
                let reason = verdict.get("reason").cloned().unwrap_or(Value::Null);
                if fire || Some(&reason) != logged.1.as_ref() {
                    // Each target fired at, and each change of why nothing was: not every empty pass.
                    let decision = if fire { json!("fire") } else { reason.clone() };
                    let pick = |name: &str| verdict.get(name).cloned().unwrap_or(Value::Null);
                    event_log::emit("npc_fight", "decision", None, json!({"decision": decision, "distance": pick("distance"),
                                                                          "hp": pick("hp"), "slot": pick("slot")}));
                    logged.1 = Some(reason);
                }
            }
        }
        let status = {
            let mut result = lock(&self.result);
            if let Some(verdict) = verdict {
                result.last_target = Some(verdict.clone());
            }
            let last = result.last_target.clone();
            let processing = last.as_ref().map(|last| {
                let distance = last.get("distance").filter(|d| truthy(d)).and_then(number);
                let place = distance.map_or(String::new(), |d| format!("{} m \u{b7} ", grouped(d)));
                let reason = last.get("reason").and_then(Value::as_str).unwrap_or("None");
                let what = if last.get("fire").is_some_and(truthy) { "fired" } else {
                    match reason {
                        "no_target" => "no target",
                        "out_of_range" => "out of range",
                        "asteroid_selected" => "asteroid, skipped",
                        "no_fresh_image" => "no fresh image",
                        "hud_layout_mismatch" => "HUD scale changed, restore it in the game",
                        "no_squad_targets" => "no squadmate has a target",
                        "squad_unreadable" => "squad panel unreadable",
                        "no_squad_target_in_range" => "no squad target in range",
                        other => other,
                    }
                };
                format!("Last: {place}{what}")
            });
            let skipped: i64 = result.skipped.values().sum();
            let lp = json!({"step": step, "cycles": result.cycles, "fired": result.fired, "skipped": skipped, "checked": true,
                "last": last.map_or(Value::Null, Value::Object),
                "gap_ms": [round_int(self.gap.0 * 1000.0), round_int(self.gap.1 * 1000.0)],
                "pause_s": [float(self.delay.0), float(self.delay.1)],
                "max_range": self.max_range_value, "kills": result.kills, "bursts": result.cycles,
                "selector": "squad", "clicks": result.clicks, "weapons": result.weapons_plain(),
                "engaged": result.engaged.as_ref().map_or(Value::Null, Engaged::plain), "last_outcome": result.last_outcome,
                "repairs": result.repairs, "stall_s": float(self.stall_seconds),
                "run_seconds": float(round_to(monotonic() - self.started, 1)), "engaged_targets": result.fired});
            (processing, lp)
        };
        self.diagnostic.update_execution(Update { phase: Some("fighting".into()), processing: status.0,
                                                  loop_step: Some(status.1), ..Update::default() });
        let counters = self.counters();
        if let Some(recorder) = lock(&self.recorder).as_mut() {
            recorder.record(&counters, false, false);
        }
    }

    fn body(self: &Arc<Self>, factory: DispatcherFactory, journal: Arc<dyn Journal>, rewards: &Arc<Mutex<RewardLog>>,
            plain_frame: Option<FrameFn>) -> Result<(), Exception> {
        self.diagnostic.attach(None, None, None, Some(Arc::new(Requests(self.backend.clone()))), None)
            .map_err(|e| raised(e, "RuntimeError"))?;
        let dispatcher = factory(self.backend.clone(), journal)?;
        let _ = self.dispatcher.set(dispatcher.clone());
        self.diagnostic.attach_dispatcher(Arc::new(Delivered(dispatcher.clone())));
        dispatcher.start()?;
        if let Some(frame) = plain_frame {
            let fight = self.clone();
            let click: Click = Box::new(move |x, y| fight.click((x, y), "combat_log_tab").map(|_| ()).map_err(|e| e.described()));
            lock(rewards).switch(&mut || frame().map_err(|e| e.described()), click, 0.5);
            lock(rewards).click = None; // ensure() is never called here; the kept click would hold the run
        }
        let mut resume_after: Option<i64> = None;
        let mut hud = HudWatch::new(None, None);
        let hud_frame: Option<Frame> = self.frame.clone().map(|frame| {
            Arc::new(move || frame()?.ok_or_else(|| Exception::runtime("no_image"))) as Frame
        });
        while !self.canceled() {
            self.publish("select", None);
            let after = lock(&self.last_input).max(monotonic() - 1.0);
            let snapshot = match self.fresh(after) {
                Look::Stopped => break,
                Look::Missing => None,
                Look::Seen(snapshot) => Some(snapshot),
            };
            let probe = match &snapshot {
                Some(snapshot) => Some(snapshot.clone()),
                None => (self.observe)()?,
            };
            if let Some(lost) = hud.check(probe.as_deref(), hud_frame.as_ref()) {
                // The game is gone (disconnected, or no HUD for a minute): an auto stop with its cause.
                event_log::emit("npc_fight", "decision", None, json!({"decision": "game_lost", "reason": lost}));
                let mut result = lock(&self.result);
                (result.state, result.reason) = ("recorded".into(), lost);
                break;
            }
            self.repair_check(snapshot.as_deref())?;
            let (verdict, judged) = self.pick_squad_target(snapshot, resume_after)?;
            let reason = verdict["reason"].as_str().unwrap_or_default().to_string();
            if reason == "stopped" {
                break;
            }
            if verdict["fire"] != json!(true) {
                *lock(&self.result).skipped.entry(reason).or_insert(0) += 1;
                self.publish("pause", Some(&verdict));
                if self.wait(self.uniform(self.delay)) {
                    break;
                }
                continue;
            }
            lock(&self.result).fired += 1;
            self.publish("fire", Some(&verdict));
            if !self.weapons(judged.as_deref(), true)?.is_empty() {
                lock(&self.result).cycles += 1;
            }
            let hp = verdict.get("hp").cloned().unwrap_or(Value::Null);
            let mut engaged = Engaged { max: verdict.get("max_hp").cloned().unwrap_or(Value::Null), best: hp.clone(), hp,
                                        drop_at: monotonic(), unreadable: 0 };
            if engaged.best.is_null() {
                engaged.max = Value::Null;
            }
            let mut stop = false;
            loop {
                lock(&self.result).engaged = Some(engaged.clone());
                self.publish("watch", None);
                if self.wait(self.uniform(self.delay)) {
                    stop = true;
                    break;
                }
                let snapshot = match self.fresh(monotonic() - self.settle - 0.05) {
                    Look::Stopped => {
                        stop = true;
                        break;
                    }
                    Look::Missing => None,
                    Look::Seen(snapshot) => Some(snapshot),
                };
                self.repair_check(snapshot.as_deref())?;
                let outcome = self.judge(snapshot.as_deref(), &mut engaged);
                lock(&self.result).engaged = Some(engaged.clone());
                if outcome == "keep" {
                    // The game may drop a toggle (a target switch, a reload): back on if so.
                    if !self.weapons(snapshot.as_deref(), true)?.is_empty() {
                        lock(&self.result).cycles += 1;
                    }
                    continue;
                }
                {
                    let mut result = lock(&self.result);
                    *result.outcomes.entry(outcome.to_string()).or_insert(0) += 1;
                    let wounded = match (number(&engaged.best), number(&engaged.max)) {
                        (Some(best), Some(max)) => best < max,
                        _ => false,
                    };
                    if outcome == "killed" || outcome == "gone" && wounded {
                        result.kills += 1;
                    }
                    result.last_outcome = Some(outcome.to_string());
                }
                if outcome == "killed" || outcome == "gone" {
                    // The game stops weapons whose target died; nothing to press.
                    let state = if self.frame.is_some() && self.has_groups() { self.firing(snapshot.as_deref())? } else { [false; 2] };
                    let mut on = lock(&self.weapons_on);
                    for (index, key) in KEYS.iter().enumerate() {
                        if !state[index] {
                            on.remove(*key);
                        }
                    }
                    self.guns_state.store(!on.is_empty(), Ordering::SeqCst);
                } else {
                    self.weapons(snapshot.as_deref(), false)?; // given up alive: they would keep firing at it
                }
                resume_after = if ROTATE_AFTER.contains(&outcome) { verdict.get("slot").and_then(Value::as_i64) } else { None };
                break;
            }
            lock(&self.result).engaged = None;
            if stop {
                break;
            }
        }
        if let Some(error) = self.dispatcher_error() {
            return Err(Exception::runtime(error));
        }
        let mut result = lock(&self.result);
        if !(result.reason.starts_with("hud_lost") || result.reason.starts_with("game_disconnected")) {
            result.state = "recorded".into();
            result.reason = if self.canceled() { "stopped" } else { "finished" }.into();
        }
        Ok(())
    }
}

fn counts(map: &IndexMap<String, i64>) -> Value {
    Value::Object(map.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

fn verdict(fire: bool, reason: &str) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("fire".into(), json!(fire));
    map.insert("reason".into(), json!(reason));
    map
}

/// Fight squadmates' targets until canceled; `gap` s before each input, `delay` s between looks.
pub fn run_npc_fight(output: &Path, options: NpcFightOptions) -> Result<Map<String, Value>, Exception> {
    let gap = window(options.gap, "gap", 0.05, 5.0)?;
    let delay = window(options.delay, "delay", 0.2, 10.0)?;
    let max_range = options.max_range.as_f64().filter(|r| 0.0 < *r && *r <= 20000.0).ok_or_else(|| Exception::value("max_range"))?;
    if options.scope != "native" && options.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    let observe = options.observe.ok_or_else(|| Exception::value("squad_selector_needs_observation"))?;
    let cancel_path = resolve(&options.cancel_file);
    // Beside the run's own folder, which starts empty.
    let rewards = Arc::new(Mutex::new(RewardLog::new(output.parent().unwrap_or(Path::new("")), 0.5)));
    let plain_frame = options.frame.clone();
    let frame: Option<FrameFn> = options.frame.map(|inner| {
        let log = rewards.clone();
        Arc::new(move || {
            let taken = (lock(&log).clock)();
            let image = inner()?;
            lock(&log).offer(image.as_ref(), taken);
            Ok(image)
        }) as FrameFn
    });
    let rng = options.rng.unwrap_or_else(Rng::from_time);
    let max_range_value = Value::Number(options.max_range.clone());
    let mut configuration = options.configuration.clone();
    configuration.insert("keys".into(), json!(KEYS));
    configuration.insert("gap_seconds".into(), json!([float(gap.0), float(gap.1)]));
    configuration.insert("delay_seconds".into(), json!([float(delay.0), float(delay.1)]));
    configuration.insert("cancel_file".into(), json!(cancel_path.to_string_lossy()));
    configuration.insert("max_range".into(), max_range_value.clone());
    configuration.insert("gun_slots".into(), json!(options.gun_slots));
    configuration.insert("rocket_slots".into(), json!(options.rocket_slots));
    let settings = Settings { frame_capacity: 1, max_frames: Some(1), ..Settings::default() };
    let diagnostic = DiagnosticRun::new(output, &format!("{}_npc_fight_loop", options.scope), &Value::Object(configuration), settings)
        .map_err(|e| raised(e, "ValueError"))?;
    let run_id = diagnostic.journal.run_id.clone();
    let journal: Arc<dyn Journal> = Arc::new(TraceSink(diagnostic.clone()));
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: format!("npc-{run_id}"), layout_id: options.profile.clone(), width: options.frame_size.0 as i64,
        height: options.frame_size.1 as i64, journal: Some(journal.clone()), ..BackendOptions::default()
    }).map_err(|e| Exception::value(e.0))?);
    let recorder = options.stats_directory.as_ref().map(|directory| RunRecorder::new(directory, &run_id, None, 2.0));
    let started = monotonic();
    let repair_enabled = options.repair_enabled.clone();
    let repair = AutoRepair::new(Box::new(move || repair_enabled()), options.repair_at, options.repair_wait);
    let weapons_on: Arc<Mutex<BTreeSet<String>>> = Arc::default(); // toggles this loop believes on (G guns, F rockets)
    let guns_state = options.guns_state.unwrap_or_default();
    guns_state.store(false, Ordering::SeqCst);
    {
        // A weapon that is on may still be switched off once a stop arrives.
        let (on, path) = (weapons_on.clone(), cancel_path.clone());
        backend.set_delivery_contract(Arc::new(move |record| {
            let key = record.key.as_deref();
            (key.is_some_and(|k| KEYS.contains(&k)) || record.kind == "mouse_click")
                && (!canceled_at(&path) || key.is_some_and(|k| lock(&on).contains(k)))
        }), None).map_err(Exception::runtime)?;
    }
    let fight = Arc::new(Fight {
        gap, delay, max_range, max_range_value, confirm_timeout: options.confirm_timeout, settle: options.settle,
        stall_seconds: options.stall_seconds, delivery_timeout: options.delivery_timeout, focus_wait: options.focus_wait,
        frame_size: options.frame_size, cancel_path, observe, frame,
        groups: [options.gun_slots.clone(), options.rocket_slots.clone()], slot_states: options.slot_states,
        focused: options.focused, diagnostic: diagnostic.clone(), backend: backend.clone(), dispatcher: OnceLock::new(),
        weapons_on: weapons_on.clone(), guns_state, last_input: Mutex::new(started), rng: Mutex::new(rng),
        result: Mutex::new(FightResult::new()), logged: Mutex::new((None, None)), recorder: Mutex::new(recorder),
        repair: Mutex::new(repair), started,
    });

    let mut error: Option<String> = None;
    if let Err(exc) = fight.body(options.dispatcher_factory, journal, &rewards, plain_frame.clone()) {
        let described = exc.described();
        {
            let mut result = lock(&fight.result);
            (result.state, result.reason) = ("blocked".into(), described.clone());
        }
        error = Some(described);
        let step = lock(&fight.logged).0.clone();
        event_log::error("npc_fight", "error", &Described(&exc), None, json!({"state": step}));
    }
    // finally:
    let mut shutdown = Map::new();
    let dispatcher = fight.dispatcher.get().cloned();
    if dispatcher.is_some() && !lock(&weapons_on).is_empty() {
        // A stop still switches off what is on.
        if let Err(exc) = fight.weapons(None, false) {
            error = error.or(Some(format!("weapons_off_failure: {}", exc.described())));
        }
    }
    {
        // Recorded so the panel can say a weapon may still be firing.
        let on = lock(&weapons_on);
        let mut result = lock(&fight.result);
        result.guns_left_on = on.contains("G");
        result.rockets_left_on = on.contains("F");
    }
    match &dispatcher {
        Some(dispatcher) => match dispatcher.stop(2.0) {
            Ok(stopped) => {
                shutdown.insert("dispatcher".into(), json!(stopped));
            }
            Err(exc) => {
                shutdown.insert("dispatcher".into(), json!(false));
                error = error.or(Some(format!("dispatcher_stop_failure: {}", exc.described())));
            }
        },
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    backend.cancel("npc_fight_finished");
    backend.flush_journal();
    shutdown.insert("input_idle".into(), json!(backend.pending_requests() == 0 && backend.held_keys().is_empty()));
    shutdown.insert("recognition".into(), json!(true)); // this loop owns neither
    shutdown.insert("source".into(), json!(true));

    let cancel_requested = fight.canceled();
    lock(&fight.result).cancel_requested = cancel_requested;
    let summary = {
        let mut log = lock(&rewards);
        match &plain_frame {
            Some(frame) => log.summary(Some(&mut || frame().map_err(|e| e.described()))),
            None => log.summary(None),
        }
    };
    let mut result = lock(&fight.result).plain();
    result.insert("rewards".into(), summary);
    if let Some(recorder) = lock(&fight.recorder).as_mut() {
        recorder.record(&fight.counters(), true, true);
        result.insert("stats_error".into(), json!(recorder.error));
    }
    let plain = Value::Object(result.clone());
    let mut report = diagnostic.close(&shutdown, &plain, error.as_deref(), 2.0).map_err(|e| raised(e, "RuntimeError"))?;
    report["result"] = plain;
    diagnostics::write_json(&diagnostic.directory.join("report.json"), &report).map_err(|e| raised(e, "OSError"))?;
    result.insert("run_id".into(), json!(run_id));
    result.insert("shutdown".into(), Value::Object(shutdown));
    result.insert("complete_diagnostics".into(), report.get("complete_diagnostics").cloned().unwrap_or(Value::Null));
    Ok(result)
}
