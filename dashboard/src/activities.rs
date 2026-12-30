//! The activity switcher (docs/architecture/activity-switcher.md): pick what Wingman does (`activities.py`).
//!
//! An activity names its sector, its ship and its routine. `switch` stops what runs, changes to
//! the activity's ship at this sector's outpost (ship_change: beacon jump, dock, COMMAND, undock),
//! then starts the routine where the beacon jump leaves the ship, or says to fly to the farm spot.
//! In another sector, `travel` then jumps there hop by hop (ship first, as the user ordered: the
//! outpost here is in reach now, the far one may not be).
//!
//! `switch` drives the dashboard's own API through a client (wingman::Wingman), so the panel's
//! Switch button (/api/activity, run in the dashboard) and `wingman switch` share it.
//!
//! An activity with `gear_from` moves its weapons onto its ship first, docked at this sector's
//! outpost: each listed ship is commanded and its weapon slots cleared into the shared hold (a ship
//! that carries none is a no-op), then the activity's ship is commanded and filled by type
//! (gear::LOADOUTS). Nothing records which ship carries the gear: the switch looks. The user,
//! 2026-11-29: gear changes are part of Switch; a run uses the ship it starts with.
//!
//! Which ship an activity flies is the user's file, dashboard/config/activity-ships.json, read at each
//! switch. An activity with arrive "spot" then flies to its spot by the map's coordinates (fly_to) and
//! starts by itself: one click on the panel's Gemino farm (the user, 2026-12-22).
//!
//! The day (dashboard/config/day.json, `wingman day`) is switches in a row: each timed part runs its
//! minutes, then the next one switches; the last part runs on until stopped.
//!
//! Deviations: the client is the `Client` trait (Python duck-typed it); `client.start(routine,
//! **request)` passes the keyword arguments given as a map, so a fake sees exactly what was
//! passed; `move_gear` (a generator) hands each row to `row(...)`, which says whether to go on.

use crate::event_log;
use crate::exception::Exception;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// arrive "beacon": the routine starts where the beacon jump left the ship; "user": the user flies
/// the ship to the farm spot, then starts it (F9 or the panel); "spot": Wingman flies it there (fly_to::SPOTS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    pub label: &'static str,
    pub sector: &'static str,
    pub routine: &'static str,
    pub arrive: &'static str,
    pub gear_from: &'static [&'static str],
    /// The routine starts in place: it mines where it was started (auto_mine --in-place).
    pub in_place: bool,
}

const fn activity(label: &'static str, sector: &'static str, routine: &'static str,
                  arrive: &'static str, gear_from: &'static [&'static str]) -> Activity {
    Activity { label, sector, routine, arrive, gear_from, in_place: false }
}

const fn in_place(activity: Activity) -> Activity {
    Activity { in_place: true, ..activity }
}

/// In the dict's insertion order.
pub const ACTIVITIES: &[(&str, Activity)] = &[
    // The user (2026-12-15): Hatir mining starts at 73.8, -69.1, 0.8, facing the first planetoid
    // right of the outpost (fly_to::SPOTS), and mines there in place: the beacon's side of the
    // field was dry, and Auto-mine wandered off.
    ("hatir_mining", in_place(activity("Hatir asteroid farm", "HATIR", "auto_mine", "spot", &[]))),
    // The user (2026-12-27): "calibaan should be prioritized over exrun". The jump-in point by the
    // planetoid (map 8.9, -98.0, -2.2) sits among big rocks: the user called it a good spot, and
    // there it gave ~58k Tylium and 53k Titanium in 20 minutes. Live 2026-12-27 19:43 Calibaan had a
    // Fortified Cylon Outpost: the jump left the Hel at its beacon (-15.9, -51.6), where 12 minutes of
    // scans found no Tylium or Titanium, so the ship flies to the planetoid spot (fly_to::SPOTS).
    ("calibaan_mining", in_place(activity("Calibaan asteroid farm", "CALIBAAN", "auto_mine", "spot", &[]))),
    // The user (2026-11-24): "exrun has ok asteroid mining as well".
    // The user (2026-12-25): mine left of the outpost (fly_to::SPOTS), in place.
    ("exrun_mining", in_place(activity("Exrun asteroid farm", "276 EXRUN", "auto_mine", "spot", &[]))),
    ("exrun_drones", activity("Exrun drone farm", "276 EXRUN", "exrun_drones", "spot", &[])),
    ("bonamist_farm", activity("Bonamist farm", "51 BONAMIST", "bonamist_farm", "user", &[])),
    ("spectris_farm", activity("Spectris farm", "SPECTRIS", "spectris_farm", "spot", &[])),
    ("gemino_farm", activity("Gemino farm", "227 GEMINO", "gemino_farm", "spot", &[])),
    // The user (2026-11-28): Hatir NPCs with the squad, Auto-fight on the Nidhogg by the outpost.
    ("hatir_npc_farm", activity("Hatir NPC farm", "HATIR", "npc_fight", "user", &["Jormung"])),
];

pub fn activity_named(name: &str) -> Option<&'static Activity> {
    ACTIVITIES.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
}

/// The day: each timed activity runs its minutes in turn, then `then` runs on until stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub timed: Vec<(String, f64)>,
    pub then: String,
}

/// A refusal for the panel: accepted false and why.
pub fn refusal(why: &str) -> Map<String, Value> {
    kwargs(vec![("accepted", json!(false)), ("reason", json!(why))])
}

/// The user's day.
pub fn day_file() -> PathBuf {
    crate::repo::root().join("dashboard").join("config").join("day.json")
}

/// The day in `file`: {"timed": [{"activity": name, "minutes": n}, ...], "then": name}, or why not.
pub fn day_plan(file: &Path) -> Result<Day, String> {
    let text = std::fs::read_to_string(file).map_err(|_| "day_file_missing".to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|error| format!("day_file_invalid: {error}"))?;
    let known = |name: Option<&str>| -> Result<String, String> {
        let name = name.ok_or("day_file_invalid: an activity is not a name")?;
        activity_named(name).map(|_| name.to_string()).ok_or_else(|| format!("day_file_unknown_activity: {name}"))
    };
    let timed = data.get("timed").and_then(Value::as_array).ok_or("day_file_invalid: no timed list")?.iter()
        .map(|part| {
            let minutes = part.get("minutes").and_then(Value::as_f64).filter(|m| *m > 0.0)
                .ok_or("day_file_invalid: minutes must be over 0")?;
            Ok((known(part.get("activity").and_then(Value::as_str))?, minutes))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Day { timed, then: known(data.get("then").and_then(Value::as_str))? })
}

/// The user's choice of ship per activity.
pub fn ships_file() -> PathBuf {
    crate::repo::root().join("dashboard").join("config").join("activity-ships.json")
}

/// The ship `activity` flies by `file`, or why there is none to fly.
pub fn ship_for(file: &Path, activity: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|_| "activity_ships_file_missing".to_string())?;
    let ships: Value = serde_json::from_str(&text).map_err(|error| format!("activity_ships_file_invalid: {error}"))?;
    match ships.get(activity).and_then(Value::as_str) {
        None => Err(format!("activity_ships_file_has_no_ship_for: {activity}")),
        Some(ship) if !crate::ship_change::SHIPS.contains(&ship) =>
            Err(format!("activity_ships_file_unknown_ship: {ship} (known: {})", crate::ship_change::SHIPS.join(", "))),
        Some(ship) => Ok(ship.to_string()),
    }
}

/// The dashboard's API as the switch drives it.
pub trait Client: Send + Sync {
    /// The routine that owns game input now, or None.
    fn running(&self) -> Result<Option<String>, Exception>;
    fn stop(&self, routine: &str) -> Result<Value, Exception>;
    /// Until `routine` has ended: its state (with its result), or None at the deadline.
    fn wait(&self, routine: &str, seconds: f64) -> Result<Option<Value>, Exception>;
    /// `start(routine, **request)`: only the keyword arguments given.
    fn start(&self, routine: &str, request: Map<String, Value>) -> Result<Value, Exception>;
    fn jump(&self, sector: &str) -> Result<Value, Exception>;
}

fn kwargs(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn get(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

/// Python's truth test.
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

/// `x or {}` for a dict-or-None.
fn or_empty(value: Option<Value>) -> Value {
    value.filter(truthy).unwrap_or_else(|| json!({}))
}

/// A finished routine's result as the panel keeps it: the routine's own fields under
/// probe_evidence, overlaid with the result's set fields.
fn finished_fields(waited: Option<Value>) -> Value {
    let result = or_empty(Some(get(&or_empty(waited), "result")));
    let mut out = or_empty(Some(get(&result, "probe_evidence"))).as_object().cloned().unwrap_or_default();
    for (key, value) in result.as_object().into_iter().flatten() {
        if !value.is_null() {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

fn row(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(kwargs(pairs))
}

fn refused(reason: Value, steps: &[Value]) -> Map<String, Value> {
    kwargs(vec![("accepted", json!(false)), ("reason", reason), ("steps", json!(steps))])
}

/// How a switch reports, how it is stopped between two routines, its ships file and its time limits.
pub struct SwitchOptions<'a> {
    pub report: Option<&'a dyn Fn(Vec<Value>)>,
    pub stopped: &'a dyn Fn() -> bool,
    pub ships: PathBuf,
    pub ship_seconds: f64,
    pub travel_seconds: f64,
    pub fly_seconds: f64,
}

impl Default for SwitchOptions<'_> {
    fn default() -> Self {
        SwitchOptions { report: None, stopped: &|| false, ships: ships_file(), ship_seconds: 420.0, travel_seconds: 900.0, fly_seconds: 1500.0 }
    }
}

/// Stop, change ship, travel, fly to the spot, start: accepted, reason, steps and the user's next step.
pub fn switch(client: &dyn Client, activity: &str, options: SwitchOptions) -> Result<Map<String, Value>, Exception> {
    let plan = activity_named(activity).ok_or_else(|| Exception::new("KeyError", format!("'{activity}'")))?;
    let SwitchOptions { report, stopped, ships, ship_seconds, travel_seconds, fly_seconds } = options;
    let ship = match ship_for(&ships, activity) {
        Ok(ship) => ship,
        Err(why) => return Ok(refused(json!(why), &[])), // before anything is stopped or moved
    };
    let mut steps: Vec<Value> = Vec::new();
    let step = |row: Value, steps: &mut Vec<Value>| {
        steps.push(row);
        if let Some(report) = report {
            report(steps.clone());
        }
    };
    if let Some(owner) = client.running()?.filter(|o| !o.is_empty()) {
        let stopped = client.stop(&owner)?;
        step(row(vec![("stop", json!(owner)), ("accepted", get(&stopped, "accepted")), ("reason", get(&stopped, "reason"))]), &mut steps);
        if client.wait(&owner, 60.0)?.is_none() {
            return Ok(refused(json!("previous_routine_did_not_stop"), &steps));
        }
    }
    let mut moved = false;
    let mut failed: Option<Value> = None;
    move_gear(client, plan, &ship, ship_seconds, &mut |gear_row| {
        if stopped() {
            failed = Some(json!("stopped"));
            return false;
        }
        step(gear_row.clone(), &mut steps);
        moved = true;
        if gear_row.get("accepted") == Some(&json!(false)) || gear_row.get("failed").is_some_and(truthy) {
            failed = Some(gear_row.get("reason").filter(|r| truthy(r)).cloned().unwrap_or(json!("gear_move_failed")));
            return false;
        }
        true
    })?;
    if let Some(reason) = failed {
        return Ok(refused(reason, &steps));
    }
    if stopped() {
        return Ok(refused(json!("stopped"), &steps));
    }
    // After a gear move the activity's ship is commanded already: only undock it.
    let started = if moved {
        client.start("ship_change", kwargs(vec![("ship", Value::Null), ("undock", json!(true))]))?
    } else {
        client.start("ship_change", kwargs(vec![("ship", json!(ship))]))?
    };
    step(row(vec![("ship_change", json!(ship)), ("accepted", get(&started, "accepted")), ("reason", get(&started, "reason"))]),
         &mut steps);
    if !truthy(&get(&started, "accepted")) {
        return Ok(refused(get(&started, "reason"), &steps));
    }
    // The panel's result keeps the routine's own fields under probe_evidence.
    let result = finished_fields(client.wait("ship_change", ship_seconds)?);
    step(row(vec![("ship_changed", get(&result, "reason")), ("sector", get(&result, "sector"))]), &mut steps);
    let reason = get(&result, "reason");
    if reason != json!("ship_changed") && reason != json!("ship_already") {
        return Ok(refused(if truthy(&reason) { reason } else { json!("ship_change_unfinished") }, &steps));
    }
    if stopped() {
        return Ok(refused(json!("stopped"), &steps));
    }
    if !crate::galaxy_map::same_sector(result.get("sector").and_then(Value::as_str), Some(plan.sector)) {
        let started = client.start("travel", kwargs(vec![("sector", json!(plan.sector))]))?;
        step(row(vec![("travel", json!(plan.sector)), ("accepted", get(&started, "accepted")), ("reason", get(&started, "reason"))]),
             &mut steps);
        if !truthy(&get(&started, "accepted")) {
            return Ok(refused(get(&started, "reason"), &steps));
        }
        let travel = finished_fields(client.wait("travel", travel_seconds)?);
        step(row(vec![("travelled", get(&travel, "reason")), ("hops", hops(&travel))]), &mut steps);
        let reason = get(&travel, "reason");
        if reason != json!("arrived") {
            return Ok(refused(if truthy(&reason) { reason } else { json!("travel_unfinished") }, &steps));
        }
    }
    if plan.arrive == "user" {
        let mut out = kwargs(vec![("accepted", json!(true)), ("reason", json!("fly_to_the_spot")), ("steps", json!(steps))]);
        out.insert("next".into(), json!(format!("fly the {ship} to the farm spot, then press F9")));
        return Ok(out);
    }
    if stopped() {
        return Ok(refused(json!("stopped"), &steps));
    }
    if plan.arrive == "spot" {
        let started = client.start("fly_to", kwargs(vec![("spot", json!(activity))]))?;
        step(row(vec![("fly_to", json!(plan.label)), ("accepted", get(&started, "accepted")), ("reason", get(&started, "reason"))]), &mut steps);
        if !truthy(&get(&started, "accepted")) {
            return Ok(refused(get(&started, "reason"), &steps));
        }
        let flown = finished_fields(client.wait("fly_to", fly_seconds)?);
        let reason = get(&flown, "reason");
        step(row(vec![("flown", reason.clone()), ("position", get(&flown, "position"))]), &mut steps);
        if reason != json!("at_spot") {
            return Ok(refused(if truthy(&reason) { reason } else { json!("flight_unfinished") }, &steps));
        }
        if stopped() {
            return Ok(refused(json!("stopped"), &steps));
        }
    }
    let request = if plan.in_place { kwargs(vec![("in_place", json!(true))]) } else { Map::new() };
    let out = client.start(plan.routine, request)?;
    step(row(vec![("start", json!(plan.routine)), ("accepted", get(&out, "accepted")), ("reason", get(&out, "reason"))]), &mut steps);
    Ok(kwargs(vec![("accepted", json!(truthy(&get(&out, "accepted")))), ("reason", get(&out, "reason")), ("steps", json!(steps))]))
}

/// `[hop.get("to") for hop in travel.get("hops") or ()]`.
fn hops(travel: &Value) -> Value {
    Value::Array(travel.get("hops").and_then(Value::as_array).into_iter().flatten().map(|hop| get(hop, "to")).collect())
}

/// One per step, the rows of moving the activity's weapons from `gear_from` onto its ship (none
/// without `gear_from`), each handed to `row`; a row with failed=True (or accepted=False) ends the
/// move, and so does `row` returning false. A ship without a loadout (gear::LOADOUTS) is flown as fitted.
pub fn move_gear(client: &dyn Client, plan: &Activity, target: &str, gear_seconds: f64, row: &mut dyn FnMut(Value) -> bool)
                 -> Result<(), Exception> {
    let Some(loadout) = crate::gear::LOADOUTS.iter().find(|(ship, _)| *ship == target) else { return Ok(()) };
    if plan.gear_from.is_empty() {
        return Ok(());
    }
    let ended = |r: &Value| r.get("failed").is_some_and(truthy) || r.get("accepted") == Some(&json!(false));
    let command = |ship: &str| -> Result<Value, Exception> {
        let started = client.start("ship_change", kwargs(vec![("ship", json!(ship)), ("stay", json!(true))]))?;
        if !truthy(&get(&started, "accepted")) {
            return Ok(json!({"command": ship, "accepted": false, "reason": get(&started, "reason")}));
        }
        let reason = get(&finished_fields(client.wait("ship_change", gear_seconds)?), "reason");
        Ok(json!({"command": ship, "reason": reason, "failed": reason != json!("ship_changed_docked")}))
    };
    let gear = |ship: &str, ops: Value| -> Result<Value, Exception> {
        let started = client.start("gear_change", kwargs(vec![("ship", json!(ship)), ("ops", ops)]))?;
        if !truthy(&get(&started, "accepted")) {
            return Ok(json!({"gear": ship, "accepted": false, "reason": get(&started, "reason")}));
        }
        let result = finished_fields(client.wait("gear_change", gear_seconds)?);
        Ok(json!({"gear": ship, "done": get(&result, "done"), "reason": get(&result, "reason"),
                  "failed": get(&result, "reason") != json!("gear_changed")}))
    };
    let slots = |ship: &str| -> Vec<&'static str> {
        crate::gear::slots(ship).into_iter().flatten().map(|(name, _)| *name).collect()
    };
    // Clears add to the carried set and only the finished fill forgets it, so a switch that stopped
    // half way (live 2026-11-29: six of the Nidhogg's eight weapons out) carries on when run again.
    for source in plan.gear_from.iter().filter(|s| **s != target) {
        let clear = json!([{"clear": {"slots": slots(source), "carry": "add"}}]);
        let commanded = command(source)?; // each only after the last held
        if !row(commanded.clone()) || ended(&commanded) {
            return Ok(());
        }
        let cleared = gear(source, clear)?;
        if !row(cleared.clone()) || ended(&cleared) {
            return Ok(());
        }
    }
    let commanded = command(target)?;
    if !row(commanded.clone()) || ended(&commanded) {
        return Ok(());
    }
    // Its own weapons go to the hold first (they are not carried, so they stay there): the user,
    // 2026-11-29, wants all of the moved set on it, and the Jormung kept 3 of its own in 8 slots.
    let mut ops = vec![json!({"clear": {"slots": slots(target)}})];
    for (kind, slots) in loadout.1 {
        ops.push(json!({"fill": {"type": kind, "slots": slots, "carried": true}}));
    }
    ops.push(json!({"forget": {}}));
    row(gear(target, Value::Array(ops))?);
    Ok(())
}

pub type ClientFactory = Arc<dyn Fn() -> Arc<dyn Client> + Send + Sync>;

/// The dashboard's one switch at a time (/api/activity): its progress for the panel.
pub struct ActivitySwitch {
    pub client_factory: ClientFactory,
    state: Arc<Mutex<Map<String, Value>>>,
    stopped: Arc<AtomicBool>,
}

fn sorted_sectors() -> Vec<&'static str> {
    let mut sectors: Vec<&str> = crate::galaxy_map::SECTORS.iter().map(|(name, _)| *name).collect();
    sectors.sort();
    sectors
}

impl ActivitySwitch {
    pub fn new(client_factory: ClientFactory) -> Self {
        let state = kwargs(vec![("activity", Value::Null), ("running", json!(false)), ("steps", json!([])), ("outcome", Value::Null)]);
        ActivitySwitch { client_factory, state: Arc::new(Mutex::new(state)), stopped: Arc::default() }
    }

    /// Stop everything: the switch starts no further routine (the running one is stopped by its owner).
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn lock(state: &Mutex<Map<String, Value>>) -> MutexGuard<'_, Map<String, Value>> {
        state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn snapshot(&self) -> Map<String, Value> {
        let mut out = Self::lock(&self.state).clone();
        out.insert("activities".into(), Value::Object(ACTIVITIES.iter().map(|(n, a)| (n.to_string(), json!(a.label))).collect()));
        out.insert("sectors".into(), json!(sorted_sectors()));
        out
    }

    /// One switch (an activity) or one jump (a sector) at a time.
    pub fn begin(&self, activity: Option<&str>, sector: Option<&str>) -> Map<String, Value> {
        if let Some(sector) = sector {
            if !crate::galaxy_map::SECTORS.iter().any(|(name, _)| *name == sector) {
                return kwargs(vec![("accepted", json!(false)), ("reason", json!("unknown_sector"))]);
            }
        } else if activity.and_then(activity_named).is_none() {
            return kwargs(vec![("accepted", json!(false)), ("reason", json!("unknown_activity"))]);
        }
        {
            let mut state = Self::lock(&self.state);
            if state.get("running") == Some(&json!(true)) {
                return kwargs(vec![("accepted", json!(false)), ("reason", json!("switch_in_progress"))]);
            }
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            *state = kwargs(vec![("activity", json!(activity)), ("sector", json!(sector)), ("running", json!(true)),
                                 ("steps", json!([])), ("outcome", Value::Null), ("started_at", crate::pyjson::float(started))]);
        }
        self.stopped.store(false, Ordering::SeqCst);
        let (state, factory, stopped) = (self.state.clone(), self.client_factory.clone(), self.stopped.clone());
        let reason = if sector.is_some() { "jumping" } else { "switching" };
        let (activity, sector) = (activity.map(str::to_string), sector.map(str::to_string));
        let spawned = std::thread::Builder::new().name("activity-switch".into())
            .spawn(move || Self::run(&state, &factory, &stopped, activity.as_deref(), sector.as_deref()));
        if let Err(error) = spawned {
            let outcome = kwargs(vec![("accepted", json!(false)), ("reason", json!(format!("RuntimeError: {error}")))]);
            Self::lock(&self.state).extend([("running".to_string(), json!(false)), ("outcome".to_string(), Value::Object(outcome))]);
        }
        kwargs(vec![("accepted", json!(true)), ("reason", json!(reason))])
    }

    /// The day's parts in a row (`day_plan`), as one switch: refused while a switch runs.
    pub fn begin_day(&self, day: Day) -> Map<String, Value> {
        {
            let mut state = Self::lock(&self.state);
            if state.get("running") == Some(&json!(true)) {
                return kwargs(vec![("accepted", json!(false)), ("reason", json!("switch_in_progress"))]);
            }
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            *state = kwargs(vec![("activity", json!("day")), ("running", json!(true)), ("steps", json!([])),
                                 ("outcome", Value::Null), ("started_at", crate::pyjson::float(started))]);
        }
        self.stopped.store(false, Ordering::SeqCst);
        let (state, factory, stopped) = (self.state.clone(), self.client_factory.clone(), self.stopped.clone());
        let spawned = std::thread::Builder::new().name("activity-day".into()).spawn(move || Self::run_day(&state, &factory, &stopped, &day));
        if let Err(error) = spawned {
            let outcome = kwargs(vec![("accepted", json!(false)), ("reason", json!(format!("RuntimeError: {error}")))]);
            Self::lock(&self.state).extend([("running".to_string(), json!(false)), ("outcome".to_string(), Value::Object(outcome))]);
        }
        kwargs(vec![("accepted", json!(true)), ("reason", json!("day_started"))])
    }

    /// Each part switches, then runs its minutes (stopped: no further part); a refused switch ends the day.
    fn run_day(state: &Arc<Mutex<Map<String, Value>>>, factory: &ClientFactory, stopped: &AtomicBool, day: &Day) {
        let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let parts: Vec<(&str, Option<f64>)> = day.timed.iter().map(|(a, m)| (a.as_str(), Some(*m)))
            .chain([(day.then.as_str(), None)]).collect();
        let mut done: Vec<Value> = Vec::new();
        let mut outcome = kwargs(vec![("accepted", json!(true)), ("reason", json!("last_part_running"))]);
        for (index, (activity, minutes)) in parts.iter().enumerate() {
            if stopped.load(Ordering::SeqCst) {
                outcome = kwargs(vec![("accepted", json!(false)), ("reason", json!("stopped"))]);
                break;
            }
            Self::lock(state).insert("part".into(), json!({"index": index, "of": parts.len(), "activity": activity}));
            let report = |steps: Vec<Value>| { Self::lock(state).insert("steps".into(), Value::Array(steps)); };
            let switched = switch(factory().as_ref(), activity,
                                  SwitchOptions { report: Some(&report), stopped: &|| stopped.load(Ordering::SeqCst), ..SwitchOptions::default() })
                .unwrap_or_else(|exc| kwargs(vec![("accepted", json!(false)), ("reason", json!(exc.described()))]));
            let accepted = truthy(&get(&Value::Object(switched.clone()), "accepted"));
            done.push(json!({"activity": activity, "accepted": accepted, "reason": get(&Value::Object(switched.clone()), "reason")}));
            Self::lock(state).insert("parts_done".into(), json!(done));
            event_log::emit("activity", "day_part", None, json!({"activity": activity, "accepted": accepted, "minutes": minutes}));
            if !accepted {
                outcome = switched;
                break;
            }
            let Some(minutes) = minutes else { break };
            let until = now() + minutes * 60.0;
            Self::lock(state).insert("part_until".into(), crate::pyjson::float(until));
            while now() < until && !stopped.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        let mut state = Self::lock(state);
        outcome.insert("parts".into(), json!(done));
        state.insert("running".into(), json!(false));
        state.insert("outcome".into(), Value::Object(outcome));
    }

    fn run(state: &Arc<Mutex<Map<String, Value>>>, factory: &ClientFactory, stopped: &AtomicBool, activity: Option<&str>, sector: Option<&str>) {
        let report = |steps: Vec<Value>| {
            Self::lock(state).insert("steps".into(), Value::Array(steps));
        };
        let attempt = || -> Result<Map<String, Value>, Exception> {
            match sector {
                Some(sector) => {
                    report(vec![json!({"travel": sector, "accepted": true, "reason": "arming"})]);
                    let jumped = factory().jump(sector)?;
                    let mut outcome = jumped.as_object().cloned().unwrap_or_default();
                    outcome.insert("steps".into(), json!([{"travelled": get(&jumped, "reason"), "hops": hops(&jumped)}]));
                    Ok(outcome)
                }
                None => switch(factory().as_ref(), activity.unwrap_or_default(),
                               SwitchOptions { report: Some(&report), stopped: &|| stopped.load(Ordering::SeqCst), ..SwitchOptions::default() }),
            }
        };
        let outcome = attempt().unwrap_or_else(|exc| kwargs(vec![("accepted", json!(false)), ("reason", json!(exc.described()))]));
        event_log::emit("activity", "switch_ended", None, json!({"activity": activity, "sector": sector,
            "reason": get(&Value::Object(outcome.clone()), "reason"), "accepted": get(&Value::Object(outcome.clone()), "accepted")}));
        let mut state = Self::lock(state);
        let steps = outcome.get("steps").cloned().unwrap_or_else(|| state.get("steps").cloned().unwrap_or(json!([])));
        state.insert("running".into(), json!(false));
        state.insert("outcome".into(), Value::Object(outcome));
        state.insert("steps".into(), steps);
    }
}
