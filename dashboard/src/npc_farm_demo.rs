//! Offline adapter for the real NPC decision loop. Never touches native input (`npc_farm_demo.py`).

use crate::ammo_restock::Rng;
use crate::clock;
use crate::npc_farm::{NpcFarm, Observation, Pending, Target};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub const SCENARIOS: [&str; 5] = ["normal", "empty", "ambiguous", "unreadable", "target_lost"];

struct Delivery {
    id: u64,
    at: f64,
}

struct Demo {
    engine: NpcFarm,
    scenario: String,
    rows: Vec<Target>,
    index: usize,
    sequence: i64,
    ack: Option<u64>,
    delivery: Option<Delivery>,
}

fn random_uniform() -> crate::npc_farm::Uniform {
    let mut rng = Rng::from_time();
    Box::new(move |a, b| rng.uniform(a, b))
}

impl Demo {
    fn snapshot(&self) -> Value {
        let mut out = self.engine.snapshot(clock::monotonic()).as_object().unwrap().clone();
        out.insert("environment".into(), json!("simulation"));
        out.insert("live_available".into(), json!(false));
        out.insert("input_authorized".into(), json!(false));
        out.insert("live_reason".into(), json!("Live NPC identity and enemy-cycle input are not verified"));
        out.insert("scenario".into(), json!(self.scenario));
        out.insert("scenarios".into(), json!(SCENARIOS));
        out.insert("simulated_selected".into(), self.rows.get(self.index).map_or(Value::Null, |t| json!(t.name)));
        Value::Object(out)
    }

    fn step(&mut self) {
        if !self.engine.active {
            return;
        }
        let now = clock::monotonic();
        if let Some(delivery) = self.delivery.take_if(|d| now >= d.at) {
            if self.scenario == "target_lost" && self.engine.phase == "returning" {
                let selected = self.rows.get(self.index).map(|t| t.identity.clone());
                let intended = self.engine.intended.clone();
                self.rows.retain(|t| Some(&t.identity) != intended.as_ref());
                self.index = self.rows.iter().position(|t| Some(&t.identity) == selected.as_ref()).unwrap_or(0);
            }
            if !self.rows.is_empty() {
                self.index = (self.index + 1) % self.rows.len();
            }
            self.ack = Some(delivery.id);
        }
        self.sequence += 1;
        let obs = Observation { sequence: self.sequence, at: now, session: "offline-demo".into(),
                                target: self.rows.get(self.index).cloned(),
                                readable: !(self.scenario == "unreadable" && self.ack.is_some()), selection_ack: self.ack };
        if let Some(Pending { id, .. }) = self.engine.tick(Some(&obs), now) {
            self.delivery = Some(Delivery { id, at: now + 0.45 });
        }
    }
}

pub struct NpcFarmDemo {
    state: Arc<Mutex<Demo>>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Default for NpcFarmDemo {
    fn default() -> Self {
        Self::new()
    }
}

impl NpcFarmDemo {
    pub fn new() -> Self {
        let demo = Demo { engine: NpcFarm::default_farm(random_uniform()), scenario: "normal".into(), rows: Vec::new(),
                          index: 0, sequence: 0, ack: None, delivery: None };
        NpcFarmDemo { state: Arc::new(Mutex::new(demo)), stop: Arc::new(AtomicBool::new(false)), thread: Mutex::new(None) }
    }

    pub fn snapshot(&self) -> Value {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).snapshot()
    }

    /// The panel's `{"action": "start" | "pause" | "reset", ...}`.
    pub fn command(&self, data: &Value) -> Value {
        let mut demo = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let refuse = |demo: &Demo, reason: &str| json!({"accepted": false, "reason": reason, "state": demo.snapshot()});
        let Some(data) = data.as_object().filter(|d| matches!(d.get("action").and_then(Value::as_str), Some("start" | "pause" | "reset"))) else {
            return refuse(&demo, "invalid_npc_command");
        };
        let action = data["action"].as_str().unwrap().to_string();
        let allowed: &[&str] = if action == "start" { &["action", "scenario", "interval", "repeat"] } else { &["action"] };
        if data.keys().any(|k| !allowed.contains(&k.as_str())) {
            return refuse(&demo, "unexpected_npc_command_fields");
        }
        match action.as_str() {
            "start" => {
                if demo.engine.active {
                    return refuse(&demo, "pause_before_restarting");
                }
                let scenario = data.get("scenario").cloned().unwrap_or(json!("normal"));
                let repeat = data.get("repeat").cloned().unwrap_or(json!(true));
                let (Some(scenario), Some(repeat)) = (scenario.as_str().filter(|s| SCENARIOS.contains(s)), repeat.as_bool()) else {
                    return refuse(&demo, "invalid_simulation_settings");
                };
                let interval = data.get("interval").cloned().unwrap_or(json!([2, 8]));
                let Ok(engine) = NpcFarm::new(&interval, 64, 45.0, 3.0, random_uniform()) else {
                    return refuse(&demo, "invalid_interval");
                };
                demo.engine = engine;
                demo.scenario = scenario.into();
                demo.rows = if scenario == "empty" { Vec::new() } else {
                    vec![Target::new("demo-a", "Raider A", Some(1800.0), 640.0, true, true),
                         Target::new("demo-b", "Raider B", Some(950.0), 640.0, true, true),
                         Target::new("demo-player", "Enemy player", Some(300.0), 1200.0, false, true),
                         Target::new("demo-c", "Escort", Some(2300.0), 880.0, true, true)]
                };
                if scenario == "ambiguous" {
                    demo.rows[1].name = "Raider A".into();
                    demo.rows[1].identity_confirmed = false;
                }
                demo.index = 0;
                demo.sequence = 0;
                demo.ack = None;
                demo.delivery = None;
                demo.engine.start(clock::monotonic(), repeat);
                let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
                if thread.is_none() {
                    let (state, stop) = (self.state.clone(), self.stop.clone());
                    *thread = Some(std::thread::Builder::new().name("npc-offline-rehearsal".into()).spawn(move || {
                        while !stop.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(100));
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            state.lock().unwrap_or_else(|e| e.into_inner()).step();
                        }
                    }).expect("spawn the rehearsal thread"));
                }
            }
            "pause" => {
                demo.engine.pause("Paused by you");
                demo.delivery = None;
            }
            _ => {
                demo.engine = NpcFarm::default_farm(random_uniform());
                demo.rows.clear();
                demo.delivery = None;
                demo.ack = None;
            }
        }
        json!({"accepted": true, "reason": format!("simulation_{action}"), "state": demo.snapshot()})
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rehearsal_selects_the_closest_raider_and_refuses_bad_commands() {
        let demo = NpcFarmDemo::new();
        assert_eq!(demo.command(&json!({"action": "fly"}))["reason"], "invalid_npc_command");
        assert_eq!(demo.command(&json!({"action": "pause", "scenario": "x"}))["reason"], "unexpected_npc_command_fields");
        assert_eq!(demo.command(&json!({"action": "start", "scenario": "nope"}))["reason"], "invalid_simulation_settings");
        assert_eq!(demo.command(&json!({"action": "start", "interval": [0, 1]}))["reason"], "invalid_interval");
        let started = demo.command(&json!({"action": "start", "repeat": false}));
        assert_eq!((started["accepted"].clone(), started["reason"].clone()), (json!(true), json!("simulation_start")));
        assert_eq!(started["state"]["interval"], json!([2, 8]));
        assert_eq!(demo.command(&json!({"action": "start"}))["reason"], "pause_before_restarting");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while demo.snapshot()["phase"] != "complete" && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let state = demo.snapshot();
        assert_eq!((state["phase"].as_str(), state["intended"].as_str()), (Some("complete"), Some("demo-b")), "{state}");
        assert_eq!(state["reason"], "Intended target selected and verified");
        assert_eq!(state["simulated_selected"], "Raider B");
        assert_eq!(demo.command(&json!({"action": "reset"}))["state"]["phase"], "idle");
        demo.close();
    }
}
