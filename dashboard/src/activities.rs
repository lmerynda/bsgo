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
//! Deviations: the client is the `Client` trait (Python duck-typed it); `client.start(routine,
//! **request)` passes the keyword arguments given as a map, so a fake sees exactly what was
//! passed; `move_gear` (a generator) hands each row to `row(...)`, which says whether to go on.

use crate::event_log;
use crate::exception::Exception;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, MutexGuard};

/// arrive "beacon": the routine starts where the beacon jump left the ship; "user": the user flies
/// the ship to the farm spot, then starts it (F9 or the panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    pub label: &'static str,
    pub sector: &'static str,
    pub ship: &'static str,
    pub routine: &'static str,
    pub arrive: &'static str,
    pub gear_from: &'static [&'static str],
    /// arrive "user": where the farm spot is, as the user named it ("" when it is theirs to know).
    pub spot: &'static str,
}

const fn activity(label: &'static str, sector: &'static str, ship: &'static str, routine: &'static str,
                  arrive: &'static str, gear_from: &'static [&'static str]) -> Activity {
    Activity { label, sector, ship, routine, arrive, gear_from, spot: "" }
}

const fn at(activity: Activity, spot: &'static str) -> Activity {
    Activity { spot, ..activity }
}

/// In the dict's insertion order.
pub const ACTIVITIES: &[(&str, Activity)] = &[
    // The user (2026-12-15): Hatir mining starts at this position, facing the first planetoid
    // right of the outpost (the beacon's side of the field was dry, and Auto-mine wandered off).
    ("hatir_mining", at(activity("Hatir asteroid farm", "HATIR", "Hel", "auto_mine", "user", &[]),
                        "73.8, -69.1, 0.8 on the sector map (M), facing the first planetoid right of the outpost")),
    // The user (2026-11-24): "exrun has ok asteroid mining as well".
    ("exrun_mining", activity("Exrun asteroid farm", "276 EXRUN", "Hel", "auto_mine", "beacon", &[])),
    ("bonamist_farm", activity("Bonamist farm", "51 BONAMIST", "Jormung", "bonamist_farm", "user", &[])),
    ("spectris_farm", activity("Spectris farm", "SPECTRIS", "Jormung", "spectris_farm", "user", &[])),
    ("gemino_farm", activity("Gemino farm", "227 GEMINO", "Jormung", "gemino_farm", "user", &["Nidhogg"])),
    // The user (2026-11-28): Hatir NPCs with the squad, Auto-fight on the Nidhogg by the outpost.
    ("hatir_npc_farm", activity("Hatir NPC farm", "HATIR", "Nidhogg", "npc_fight", "user", &["Jormung"])),
];

pub fn activity_named(name: &str) -> Option<&'static Activity> {
    ACTIVITIES.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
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

/// Stop, change ship, start: accepted, reason, steps and the user's next step.
pub fn switch(client: &dyn Client, activity: &str, report: Option<&dyn Fn(Vec<Value>)>, ship_seconds: f64, travel_seconds: f64)
              -> Result<Map<String, Value>, Exception> {
    let plan = activity_named(activity).ok_or_else(|| Exception::new("KeyError", format!("'{activity}'")))?;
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
    move_gear(client, plan, ship_seconds, &mut |gear_row| {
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
    // After a gear move the activity's ship is commanded already: only undock it.
    let started = if moved {
        client.start("ship_change", kwargs(vec![("ship", Value::Null), ("undock", json!(true))]))?
    } else {
        client.start("ship_change", kwargs(vec![("ship", json!(plan.ship))]))?
    };
    step(row(vec![("ship_change", json!(plan.ship)), ("accepted", get(&started, "accepted")), ("reason", get(&started, "reason"))]),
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
        let spot = if plan.spot.is_empty() { "the farm spot".to_string() } else { plan.spot.to_string() };
        out.insert("next".into(), json!(format!("fly the {} to {spot}, then press F9", plan.ship)));
        return Ok(out);
    }
    let out = client.start(plan.routine, Map::new())?;
    step(row(vec![("start", json!(plan.routine)), ("accepted", get(&out, "accepted")), ("reason", get(&out, "reason"))]), &mut steps);
    Ok(kwargs(vec![("accepted", json!(truthy(&get(&out, "accepted")))), ("reason", get(&out, "reason")), ("steps", json!(steps))]))
}

/// `[hop.get("to") for hop in travel.get("hops") or ()]`.
fn hops(travel: &Value) -> Value {
    Value::Array(travel.get("hops").and_then(Value::as_array).into_iter().flatten().map(|hop| get(hop, "to")).collect())
}

/// One per step, the rows of moving the activity's weapons from `gear_from` onto its ship (none
/// without `gear_from`), each handed to `row`; a row with failed=True (or accepted=False) ends the
/// move, and so does `row` returning false.
pub fn move_gear(client: &dyn Client, plan: &Activity, gear_seconds: f64, row: &mut dyn FnMut(Value) -> bool) -> Result<(), Exception> {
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
    for source in plan.gear_from.iter().filter(|s| **s != plan.ship) {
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
    let commanded = command(plan.ship)?;
    if !row(commanded.clone()) || ended(&commanded) {
        return Ok(());
    }
    // Its own weapons go to the hold first (they are not carried, so they stay there): the user,
    // 2026-11-29, wants all of the moved set on it, and the Jormung kept 3 of its own in 8 slots.
    let mut ops = vec![json!({"clear": {"slots": slots(plan.ship)}})];
    let loadout = crate::gear::LOADOUTS.iter().find(|(ship, _)| *ship == plan.ship)
        .ok_or_else(|| Exception::new("KeyError", format!("'{}'", plan.ship)))?;
    for (kind, slots) in loadout.1 {
        ops.push(json!({"fill": {"type": kind, "slots": slots, "carried": true}}));
    }
    ops.push(json!({"forget": {}}));
    row(gear(plan.ship, Value::Array(ops))?);
    Ok(())
}

pub type ClientFactory = Arc<dyn Fn() -> Arc<dyn Client> + Send + Sync>;

/// The dashboard's one switch at a time (/api/activity): its progress for the panel.
pub struct ActivitySwitch {
    pub client_factory: ClientFactory,
    state: Arc<Mutex<Map<String, Value>>>,
}

fn sorted_sectors() -> Vec<&'static str> {
    let mut sectors: Vec<&str> = crate::galaxy_map::SECTORS.iter().map(|(name, _)| *name).collect();
    sectors.sort();
    sectors
}

impl ActivitySwitch {
    pub fn new(client_factory: ClientFactory) -> Self {
        let state = kwargs(vec![("activity", Value::Null), ("running", json!(false)), ("steps", json!([])), ("outcome", Value::Null)]);
        ActivitySwitch { client_factory, state: Arc::new(Mutex::new(state)) }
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
        let (state, factory) = (self.state.clone(), self.client_factory.clone());
        let reason = if sector.is_some() { "jumping" } else { "switching" };
        let (activity, sector) = (activity.map(str::to_string), sector.map(str::to_string));
        let spawned = std::thread::Builder::new().name("activity-switch".into())
            .spawn(move || Self::run(&state, &factory, activity.as_deref(), sector.as_deref()));
        if let Err(error) = spawned {
            let outcome = kwargs(vec![("accepted", json!(false)), ("reason", json!(format!("RuntimeError: {error}")))]);
            Self::lock(&self.state).extend([("running".to_string(), json!(false)), ("outcome".to_string(), Value::Object(outcome))]);
        }
        kwargs(vec![("accepted", json!(true)), ("reason", json!(reason))])
    }

    fn run(state: &Arc<Mutex<Map<String, Value>>>, factory: &ClientFactory, activity: Option<&str>, sector: Option<&str>) {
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
                None => switch(factory().as_ref(), activity.unwrap_or_default(), Some(&report), 420.0, 900.0),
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
