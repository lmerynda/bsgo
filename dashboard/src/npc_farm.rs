//! Bounded enemy discovery and return-to-target decisions, with no input backend (`npc_farm.py`).
//!
//! An adapter must provide confirmed, session-local target identities and explicit selection
//! acknowledgments. Names, HP and distance are not identity keys.
//!
//! Python's random interval comes from a `uniform(a, b)` callable, kept as one here.

use crate::pyjson::float;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub identity: String,
    pub name: String,
    pub distance: Option<f64>,
    pub hp: f64,
    pub npc: bool,
    pub hostile: bool,
    pub identity_confirmed: bool,
}

impl Target {
    pub fn new(identity: &str, name: &str, distance: Option<f64>, hp: f64, npc: bool, hostile: bool) -> Self {
        Target { identity: identity.into(), name: name.into(), distance, hp, npc, hostile, identity_confirmed: true }
    }

    /// `asdict(target)`; whole-number values are written as ints, as the demo's rows hold them.
    pub fn plain(&self) -> Value {
        let number = |v: f64| if v.fract() == 0.0 && v.abs() < 1e15 { json!(v as i64) } else { float(v) };
        json!({"identity": self.identity, "name": self.name, "distance": self.distance.map(number), "hp": number(self.hp),
               "npc": self.npc, "hostile": self.hostile, "identity_confirmed": self.identity_confirmed})
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub sequence: i64,
    pub at: f64,
    pub session: String,
    pub target: Option<Target>,
    pub readable: bool,
    pub selection_ack: Option<u64>,
}

/// One request to press the select-next-enemy key.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub id: u64,
    pub key: &'static str,
    pub kind: &'static str,
    pub issued_at: f64,
    pub after_sequence: i64,
}

impl Pending {
    pub fn plain(&self) -> Value {
        json!({"id": self.id, "key": self.key, "kind": self.kind, "issued_at": float(self.issued_at), "after_sequence": self.after_sequence})
    }
}

pub type Uniform = Box<dyn FnMut(f64, f64) -> f64 + Send>;

pub struct NpcFarm {
    pub interval: (f64, f64),
    /// The interval as given, for `snapshot` (Python echoes its ints or floats).
    pub interval_given: Value,
    pub max_steps: u32,
    pub pass_timeout: f64,
    pub selection_timeout: f64,
    pub uniform: Uniform,
    pub phase: &'static str,
    pub reason: String,
    pub active: bool,
    pub repeat: bool,
    pub intended: Option<String>,
    pub selected: Option<String>,
    pub pending: Option<Pending>,
    pub next_pass_at: Option<f64>,
    pub targets: IndexMap<String, Target>,
    pub events: Vec<String>,
    pub passes: u64,
    pub steps: u32,
    pub request_id: u64,
    pub session: Option<String>,
    started_at: f64,
    anchor: Option<String>,
    return_seen: IndexSet<Option<String>>,
    last_sequence: i64,
}

impl NpcFarm {
    /// Python's defaults: interval (2, 8) s, 64 steps, 45 s pass, 3 s selection.
    pub fn default_farm(uniform: Uniform) -> Self {
        Self::new(&json!([2.0, 8.0]), 64, 45.0, 3.0, uniform).unwrap()
    }

    /// `interval` is a JSON pair of seconds, as the panel sends it.
    pub fn new(interval: &Value, max_steps: u32, pass_timeout: f64, selection_timeout: f64, uniform: Uniform) -> Result<Self, String> {
        let bounds: Option<Vec<f64>> = interval.as_array().filter(|a| a.len() == 2)
            .and_then(|a| a.iter().map(|v| v.as_f64().filter(|x| x.is_finite())).collect());
        let Some(bounds) = bounds.filter(|b| 1.0 <= b[0] && b[0] <= b[1] && b[1] <= 60.0) else {
            return Err("interval_must_be_ordered_between_1_and_60_seconds".into());
        };
        let given = interval.clone();
        let interval = (bounds[0], bounds[1]);
        if !(1..=256).contains(&max_steps) {
            return Err("invalid_step_budget".into());
        }
        if !(0.0 < selection_timeout && selection_timeout <= pass_timeout && pass_timeout <= 120.0) {
            return Err("invalid_time_budget".into());
        }
        Ok(NpcFarm {
            interval, interval_given: given, max_steps, pass_timeout, selection_timeout, uniform, phase: "idle", reason: "Ready for an offline rehearsal".into(),
            active: false, repeat: true, intended: None, selected: None, pending: None, next_pass_at: None, targets: IndexMap::new(),
            events: Vec::new(), passes: 0, steps: 0, request_id: 0, session: None, started_at: 0.0, anchor: None,
            return_seen: IndexSet::new(), last_sequence: -1,
        })
    }

    pub fn log(&mut self, message: String) {
        self.events.push(message);
        if self.events.len() > 16 {
            let extra = self.events.len() - 16;
            self.events.drain(..extra);
        }
    }

    pub fn start(&mut self, now: f64, repeat: bool) -> bool {
        if self.active {
            return false;
        }
        self.active = true;
        self.repeat = repeat;
        self.begin(now);
        true
    }

    fn begin(&mut self, now: f64) {
        self.phase = "discovering";
        self.reason = "Reading the first target".into();
        self.started_at = now;
        self.steps = 0;
        self.anchor = None;
        self.pending = None;
        self.next_pass_at = None;
        self.targets.clear();
        self.return_seen.clear();
        self.last_sequence = -1;
        self.passes += 1;
        let message = format!("Pass {}: discover the enemy cycle", self.passes);
        self.log(message);
    }

    pub fn pause(&mut self, reason: &str) {
        self.active = false;
        self.phase = "paused";
        self.reason = reason.into();
        self.pending = None;
        self.next_pass_at = None;
        self.log(reason.into());
    }

    pub fn fail(&mut self, reason: &str) {
        self.pause(reason);
        self.phase = "blocked";
    }

    fn finish(&mut self, now: f64, reason: &str) {
        self.reason = reason.into();
        self.pending = None;
        self.log(reason.into());
        if self.repeat {
            self.phase = "waiting";
            let wait = (self.uniform)(self.interval.0, self.interval.1);
            self.next_pass_at = Some(now + wait);
        } else {
            self.phase = "complete";
            self.active = false;
        }
    }

    fn next(&mut self, obs: &Observation, now: f64) -> Option<Pending> {
        if self.steps >= self.max_steps {
            self.fail("Selection budget exhausted; cycle or return could not be verified");
            return None;
        }
        self.steps += 1;
        self.request_id += 1;
        self.pending = Some(Pending { id: self.request_id, key: "x", kind: "select_next_enemy", issued_at: now, after_sequence: obs.sequence });
        self.reason = "Waiting for the next confirmed selection".into();
        let message = format!("X {}: {}", self.steps, self.phase);
        self.log(message);
        self.pending.clone()
    }

    fn choose(&mut self, obs: &Observation, now: f64) -> Option<Pending> {
        let eligible: Vec<Target> = self.targets.values().filter(|t| t.npc && t.hostile && t.hp > 0.0).cloned().collect();
        let previous = eligible.iter().find(|t| Some(&t.identity) == self.intended.as_ref()).cloned();
        let chosen = if let Some(previous) = previous {
            Some(previous)
        } else if eligible.iter().any(|t| t.distance.is_none_or(|d| !d.is_finite() || d < 0.0)) {
            self.fail("Cannot choose closest: an eligible NPC range is unreadable");
            return None;
        } else {
            eligible.iter().min_by(|a, b| a.distance.unwrap().partial_cmp(&b.distance.unwrap()).unwrap().then(a.identity.cmp(&b.identity))).cloned()
        };
        let Some(chosen) = chosen else {
            self.intended = None;
            self.finish(now, "Cycle complete; no eligible NPC found");
            return None;
        };
        let retained = Some(&chosen.identity) == self.intended.as_ref();
        self.intended = Some(chosen.identity.clone());
        self.log(format!("{}{}", if retained { "Retain " } else { "Choose closest: " }, chosen.name));
        self.phase = "returning";
        self.reason = "Cycling back to the intended target".into();
        if self.selected == self.intended {
            self.finish(now, "Intended target selected and verified");
            return None;
        }
        self.return_seen.insert(self.selected.clone());
        self.next(obs, now)
    }

    /// Consume fresh evidence; return at most one selection intent per call.
    pub fn tick(&mut self, obs: Option<&Observation>, now: f64) -> Option<Pending> {
        if !self.active {
            return None;
        }
        if self.phase == "waiting" {
            if self.next_pass_at.is_some_and(|at| now < at) {
                return None;
            }
            self.begin(now);
        }
        if now - self.started_at >= self.pass_timeout {
            self.fail("Detection pass timed out");
            return None;
        }
        if self.pending.as_ref().is_some_and(|p| now - p.issued_at >= self.selection_timeout) {
            self.fail("Selection was not confirmed; stopped without retrying X");
            return None;
        }
        let Some(obs) = obs.filter(|o| o.readable && 0.0 <= now - o.at && now - o.at < 2.0) else {
            self.reason = "Waiting for a fresh, readable target observation".into();
            return None;
        };
        if self.session.as_ref().is_some_and(|s| *s != obs.session) {
            self.fail("Game session changed; target continuity lost");
            return None;
        }
        self.session = Some(obs.session.clone());
        if obs.sequence <= self.last_sequence {
            return None;
        }
        if let Some(pending) = &self.pending
            && (obs.selection_ack != Some(pending.id) || obs.sequence <= pending.after_sequence || obs.at <= pending.issued_at) {
            return None;
        }
        let acknowledged = self.pending.is_some();
        self.pending = None;
        self.last_sequence = obs.sequence;
        if let Some(target) = &obs.target
            && (!target.identity_confirmed || target.identity.is_empty() || !target.hp.is_finite() || target.hp < 0.0) {
            self.fail("Target identity is ambiguous; a complete cycle cannot be established");
            return None;
        }
        self.selected = obs.target.as_ref().map(|t| t.identity.clone());
        let Some(target) = obs.target.clone() else {
            if self.anchor.is_some() {
                self.fail("Selection disappeared during the pass");
            } else if acknowledged {
                self.intended = None;
                self.finish(now, "No enemies selected after X");
            } else {
                return self.next(obs, now);
            }
            return None;
        };
        if self.phase == "returning" {
            if self.selected == self.intended {
                if !target.npc || !target.hostile || target.hp <= 0.0 {
                    self.fail("Intended target is no longer an eligible NPC");
                    return None;
                }
                self.targets.insert(target.identity.clone(), target);
                self.finish(now, "Intended target selected and verified");
                return None;
            }
            if self.return_seen.contains(&self.selected) {
                self.fail("Intended target disappeared or the cycle changed during return");
                return None;
            }
            self.return_seen.insert(self.selected.clone());
            return self.next(obs, now);
        }
        if self.anchor.is_none() {
            self.anchor = Some(target.identity.clone());
        } else if self.anchor.as_ref() == Some(&target.identity) && acknowledged {
            self.targets.insert(target.identity.clone(), target);
            let message = format!("Cycle closed: {} distinct targets", self.targets.len());
            self.log(message);
            return self.choose(obs, now);
        } else if self.targets.contains_key(&target.identity) {
            self.fail("Cycle repeated before returning to its first target");
            return None;
        }
        self.targets.insert(target.identity.clone(), target);
        self.next(obs, now)
    }

    pub fn snapshot(&self, now: f64) -> Value {
        let mut out = Map::new();
        out.insert("phase".into(), json!(self.phase));
        out.insert("reason".into(), json!(self.reason));
        out.insert("active".into(), json!(self.active));
        out.insert("pass_number".into(), json!(self.passes));
        out.insert("steps".into(), json!(self.steps));
        out.insert("max_steps".into(), json!(self.max_steps));
        out.insert("intended".into(), json!(self.intended));
        out.insert("selected".into(), json!(self.selected));
        out.insert("next_pass_seconds".into(), self.next_pass_at.map_or(Value::Null, |at| float(0.0f64.max(at - now))));
        out.insert("interval".into(), self.interval_given.clone());
        out.insert("targets".into(), Value::Array(self.targets.values().map(Target::plain).collect()));
        out.insert("events".into(), json!(self.events));
        out.insert("pending".into(), self.pending.as_ref().map_or(Value::Null, Pending::plain));
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pyjson_text(value: &Value) -> String {
        crate::pyjson::dumps(value, crate::pyjson::DEFAULT).unwrap()
    }

    fn obs(sequence: i64, at: f64, target: Option<&Target>, ack: Option<u64>) -> Observation {
        Observation { sequence, at, session: "s".into(), target: target.cloned(), readable: true, selection_ack: ack }
    }

    #[test]
    fn a_cycle_is_discovered_closed_and_the_closest_npc_selected() {
        let (a, b, player) = (Target::new("a", "Raider A", Some(1800.0), 640.0, true, true),
                              Target::new("b", "Raider B", Some(950.0), 640.0, true, true),
                              Target::new("p", "Enemy player", Some(300.0), 1200.0, false, true));
        let mut farm = NpcFarm::default_farm(Box::new(|lo, _| lo));
        assert!(farm.start(0.0, true));
        let first = farm.tick(Some(&obs(1, 0.1, Some(&a), None)), 0.2).unwrap();
        assert_eq!((first.id, first.after_sequence), (1, 1));
        let second = farm.tick(Some(&obs(2, 0.5, Some(&b), Some(1))), 0.6).unwrap();
        let third = farm.tick(Some(&obs(3, 0.9, Some(&player), Some(second.id))), 1.0).unwrap();
        // The cycle closes on A; B is the closest NPC, so X is pressed toward it.
        let back = farm.tick(Some(&obs(4, 1.3, Some(&a), Some(third.id))), 1.4).unwrap();
        assert_eq!((farm.phase, farm.intended.as_deref()), ("returning", Some("b")));
        assert_eq!(farm.tick(Some(&obs(5, 1.7, Some(&b), Some(back.id))), 1.8), None);
        assert_eq!((farm.phase, farm.reason.as_str()), ("waiting", "Intended target selected and verified"));
        assert_eq!(farm.snapshot(2.8)["next_pass_seconds"], json!(1.0), "next pass at 1.8 + 2");
        assert_eq!(pyjson_text(&farm.snapshot(1.8)["interval"]), "[2.0, 8.0]");
        assert_eq!(farm.events[0], "Pass 1: discover the enemy cycle");
        assert!(farm.events.contains(&"Choose closest: Raider B".to_string()));
    }

    #[test]
    fn an_unconfirmed_selection_stops_without_retrying() {
        let a = Target::new("a", "Raider A", Some(1800.0), 640.0, true, true);
        let mut farm = NpcFarm::default_farm(Box::new(|lo, _| lo));
        farm.start(0.0, false);
        farm.tick(Some(&obs(1, 0.1, Some(&a), None)), 0.2).unwrap();
        assert_eq!(farm.tick(Some(&obs(2, 0.5, Some(&a), None)), 0.6), None, "no acknowledgement yet");
        assert_eq!(farm.tick(None, 3.3), None);
        assert_eq!((farm.phase, farm.reason.as_str(), farm.active), ("blocked", "Selection was not confirmed; stopped without retrying X", false));
        assert_eq!(NpcFarm::new(&json!([0.5, 8]), 64, 45.0, 3.0, Box::new(|lo, _| lo)).err().unwrap(), "interval_must_be_ordered_between_1_and_60_seconds");
    }
}
