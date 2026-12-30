//! test_activities.py: the activity switcher's chain: stop what runs, change ship, then start or
//! hand over to the user.

use bsgo::activities::{ActivitySwitch, Client, Day, SwitchOptions, day_file, day_plan, ship_for, ships_file, switch};
use bsgo::exception::Exception;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

/// The dashboard's API as the switch drives it: what runs, starts, stops and their results.
struct Dashboard {
    owner: Mutex<Option<String>>,
    sector: &'static str,
    ship_change: &'static str,
    travel: &'static str,
    gear: &'static str,
    flight: &'static str,
    calls: Mutex<Vec<(String, String, Value)>>,
    last: Mutex<Map<String, Value>>,
    gate: Option<Arc<(Mutex<bool>, std::sync::Condvar)>>,
}

impl Dashboard {
    fn new() -> Dashboard {
        Dashboard { owner: Mutex::new(None), sector: "51 BONAMIST", ship_change: "ship_changed", travel: "arrived",
                    gear: "gear_changed", flight: "at_spot", calls: Mutex::default(), last: Mutex::default(), gate: None }
    }

    fn in_sector(sector: &'static str) -> Dashboard {
        Dashboard { sector, ..Dashboard::new() }
    }

    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn routines(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.1).collect()
    }
}

fn call(kind: &str, routine: &str, request: Value) -> (String, String, Value) {
    (kind.into(), routine.into(), request)
}

impl Client for Dashboard {
    fn running(&self) -> Result<Option<String>, Exception> {
        Ok(self.owner.lock().unwrap().clone())
    }

    fn stop(&self, routine: &str) -> Result<Value, Exception> {
        self.calls.lock().unwrap().push(call("stop", routine, Value::Null));
        *self.owner.lock().unwrap() = None;
        Ok(json!({"accepted": true, "reason": "stopping"}))
    }

    fn wait(&self, routine: &str, _seconds: f64) -> Result<Option<Value>, Exception> {
        if let Some(gate) = &self.gate {
            let (open, wake) = &**gate;
            let guard = open.lock().unwrap();
            let _ = wake.wait_timeout_while(guard, std::time::Duration::from_secs(5), |open| !*open).unwrap();
        }
        Ok(Some(match routine {
            "travel" => {
                let hops = if self.travel == "arrived" { json!([{"to": "MUNINN"}, {"to": "HATIR"}]) } else { json!([]) };
                json!({"result": {"reason": null, "probe_evidence": {"reason": self.travel, "hops": hops}}})
            }
            "ship_change" => {
                // As the panel reports it: the routine's own fields under probe_evidence.
                let reason = if self.ship_change != "ship_changed" {
                    self.ship_change // a failure stays a failure
                } else if self.last.lock().unwrap().get("stay").is_some_and(|v| v == &json!(true)) {
                    "ship_changed_docked"
                } else {
                    "ship_changed"
                };
                json!({"result": {"reason": reason, "sector": null, "probe_evidence": {"reason": reason, "sector": self.sector}}})
            }
            "gear_change" => json!({"result": {"reason": self.gear, "probe_evidence": {"reason": self.gear, "done": ["fill-W1"]}}}),
            "fly_to" => json!({"result": {"reason": self.flight, "probe_evidence": {"reason": self.flight, "position": [86.1, 56.6, -0.1]}}}),
            _ => json!({"state": "recorded"}),
        }))
    }

    fn start(&self, routine: &str, request: Map<String, Value>) -> Result<Value, Exception> {
        self.calls.lock().unwrap().push(call("start", routine, Value::Object(request.clone())));
        *self.last.lock().unwrap() = request;
        Ok(json!({"accepted": true, "reason": "arming"}))
    }

    fn jump(&self, sector: &str) -> Result<Value, Exception> {
        self.calls.lock().unwrap().push(call("jump", sector, Value::Null));
        Ok(json!({"accepted": true, "reason": "arrived", "sector": sector, "hops": [{"to": "MUNINN"}, {"to": sector}]}))
    }
}

fn run(dashboard: &Dashboard, activity: &str) -> Map<String, Value> {
    switch(dashboard, activity, SwitchOptions::default()).unwrap()
}

fn outcome(out: &Map<String, Value>) -> (Value, Value) {
    (out["accepted"].clone(), out["reason"].clone())
}

const W: [&str; 8] = ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"];

#[test]
fn a_farm_moves_its_weapons_from_the_other_farm_ship_before_its_own_change() {
    let dashboard = Dashboard::in_sector("HATIR");
    let out = run(&dashboard, "hatir_npc_farm");
    let calls = dashboard.calls();
    let starts: Vec<(String, Value)> = calls.iter().map(|c| (c.1.clone(), c.2.get("ship").cloned().unwrap_or(Value::Null))).collect();
    assert_eq!(starts, [("ship_change".into(), json!("Jormung")), ("gear_change".into(), json!("Jormung")),
                        ("ship_change".into(), json!("Nidhogg")), ("gear_change".into(), json!("Nidhogg")),
                        ("ship_change".into(), Value::Null)]);
    assert_eq!(calls[4].2, json!({"ship": null, "undock": true}), "only undocks the commanded ship");
    assert_eq!(calls[0].2["stay"], json!(true), "commanded and kept docked");
    assert_eq!(calls[1].2["ops"], json!([{"clear": {"slots": W, "carry": "add"}}]));
    let ops = calls[3].2["ops"].as_array().unwrap();
    assert!(ops[1..ops.len() - 1].iter().all(|op| op["fill"]["carried"] == json!(true)), "only what the clear took out");
    assert_eq!(ops[0], json!({"clear": {"slots": W}}), "its own weapons to the hold first, not carried");
    let types: Vec<&Value> = ops[1..ops.len() - 1].iter().map(|op| &op["fill"]["type"]).collect();
    assert_eq!(types, [&json!("Missile launchers"), &json!("Cannons")]);
    assert_eq!(ops[ops.len() - 1], json!({"forget": {}}), "the carried set is forgotten only once filled");
    assert_eq!(outcome(&out), (json!(true), json!("fly_to_the_spot")));
}

/// The user (2026-12-22): click Gemino farm, and Wingman makes sure of the Fenrir, jumps to Gemino, flies
/// to the spot and starts the NPC farm.
#[test]
fn gemino_farm_takes_the_fenrir_jumps_flies_to_the_spot_and_starts_by_itself() {
    let dashboard = Dashboard::in_sector("HATIR");
    let out = run(&dashboard, "gemino_farm");
    assert_eq!(dashboard.calls(), [call("start", "ship_change", json!({"ship": "Fenrir"})), call("start", "travel", json!({"sector": "227 GEMINO"})),
                                   call("start", "fly_to", json!({"spot": "gemino_farm"})), call("start", "gemino_farm", json!({}))]);
    assert_eq!(out["accepted"], json!(true));
    assert!(out["steps"].as_array().unwrap().contains(&json!({"flown": "at_spot", "position": [86.1, 56.6, -0.1]})));
    // In Gemino already: no jump.
    let there = Dashboard { ship_change: "ship_already", ..Dashboard::in_sector("227 GEMINO") };
    run(&there, "gemino_farm");
    assert_eq!(there.routines(), ["ship_change", "fly_to", "gemino_farm"]);
}

#[test]
fn exrun_drones_uses_the_fenrir_and_fires_only_after_arrival_above_the_belt() {
    let dashboard = Dashboard::in_sector("47 TARTALON");
    let out = run(&dashboard, "exrun_drones");
    assert_eq!(out["accepted"], true, "{out:?}");
    assert_eq!(dashboard.calls(), [call("start", "ship_change", json!({"ship": "Fenrir"})),
        call("start", "travel", json!({"sector": "276 EXRUN"})),
        call("start", "fly_to", json!({"spot": "exrun_drones"})), call("start", "exrun_drones", json!({}))]);
    let failed = Dashboard { flight: "steering_failed", ship_change: "ship_already", ..Dashboard::in_sector("276 EXRUN") };
    assert_eq!(run(&failed, "exrun_drones")["reason"], "steering_failed");
    assert_eq!(failed.routines(), ["ship_change", "fly_to"]);
}

#[test]
fn a_flight_that_does_not_reach_the_spot_starts_no_farm() {
    let dashboard = Dashboard { flight: "spot_not_reached", ..Dashboard::in_sector("227 GEMINO") };
    let out = run(&dashboard, "gemino_farm");
    assert_eq!(outcome(&out), (json!(false), json!("spot_not_reached")));
    assert_eq!(dashboard.routines(), ["ship_change", "fly_to"]);
}

#[test]
fn stop_everything_between_two_steps_starts_nothing_more() {
    let dashboard = Dashboard::in_sector("HATIR");
    let stopped = || dashboard.routines().contains(&"travel".to_string());
    let out = switch(&dashboard, "gemino_farm", SwitchOptions { stopped: &stopped, ..SwitchOptions::default() }).unwrap();
    assert_eq!(outcome(&out), (json!(false), json!("stopped")));
    assert_eq!(dashboard.routines(), ["ship_change", "travel"]);
}

#[test]
fn the_ships_file_picks_the_ship_and_a_bad_one_moves_nothing() {
    let folder = std::env::temp_dir().join(format!("bsgo-ships-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&folder).unwrap();
    let ships = folder.join("activity-ships.json");
    let with = |text: &str| {
        std::fs::write(&ships, text).unwrap();
        let dashboard = Dashboard { owner: Mutex::new(Some("auto_mine".into())), ..Dashboard::in_sector("227 GEMINO") };
        let out = switch(&dashboard, "gemino_farm", SwitchOptions { ships: ships.clone(), ..SwitchOptions::default() }).unwrap();
        (dashboard, out["reason"].as_str().unwrap().to_string())
    };
    let (dashboard, _) = with(r#"{"gemino_farm": "Jormung"}"#);
    assert_eq!(dashboard.calls()[1], call("start", "ship_change", json!({"ship": "Jormung"})));
    for (text, reason) in [(r#"{"gemino_farm": "Galactica"}"#, "activity_ships_file_unknown_ship: Galactica (known: Hel, Jormung, Nidhogg, Fenrir)"),
                           ("{}", "activity_ships_file_has_no_ship_for: gemino_farm"), ("{", "activity_ships_file_invalid")] {
        let (dashboard, why) = with(text);
        assert!(why.starts_with(reason), "{why}");
        assert_eq!(dashboard.calls(), [], "nothing stopped, nothing started");
    }
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(ship_for(&ships, "gemino_farm"), Err("activity_ships_file_missing".into()));
}

#[test]
fn every_activity_has_a_ship_in_the_file() {
    for (name, _) in bsgo::activities::ACTIVITIES {
        assert!(ship_for(&ships_file(), name).is_ok(), "{name}");
    }
}

#[test]
fn a_failed_command_starts_no_gear_step() {
    let dashboard = Dashboard { ship_change: "ship_not_in_hangar", ..Dashboard::in_sector("HATIR") };
    let out = run(&dashboard, "hatir_npc_farm");
    assert_eq!(outcome(&out), (json!(false), json!("ship_not_in_hangar")));
    assert_eq!(dashboard.routines(), ["ship_change"]);
}

#[test]
fn a_gear_step_that_fails_ends_the_switch_before_undocking() {
    let dashboard = Dashboard { gear: "install_dialog_not_shown", ..Dashboard::in_sector("HATIR") };
    let out = run(&dashboard, "hatir_npc_farm");
    assert_eq!(outcome(&out), (json!(false), json!("install_dialog_not_shown")));
    assert_eq!(dashboard.routines(), ["ship_change", "gear_change"]);
}

#[test]
fn mining_moves_no_gear() {
    let dashboard = Dashboard::in_sector("HATIR");
    run(&dashboard, "hatir_mining");
    assert!(!dashboard.routines().contains(&"gear_change".to_string()));
}

#[test]
fn a_platform_farm_stops_the_running_routine_changes_ship_and_asks_for_the_spot() {
    let dashboard = Dashboard { owner: Mutex::new(Some("auto_mine".into())), ..Dashboard::new() };
    let out = run(&dashboard, "bonamist_farm");
    assert_eq!(dashboard.calls(), [call("stop", "auto_mine", Value::Null), call("start", "ship_change", json!({"ship": "Jormung"}))]);
    assert_eq!(outcome(&out), (json!(true), json!("fly_to_the_spot")));
    assert!(out["next"].as_str().unwrap().contains("F9"));
}

#[test]
fn hatir_mining_in_hatir_changes_to_the_hel_flies_to_the_spot_and_mines_in_place() {
    // The user (2026-12-15): Hatir mining starts at 73.8, -69.1, 0.8, facing the first planetoid,
    // and stays there (auto_mine --in-place).
    let dashboard = Dashboard::in_sector("HATIR");
    let out = run(&dashboard, "hatir_mining");
    assert_eq!(dashboard.calls(), [call("start", "ship_change", json!({"ship": "Hel"})),
                                   call("start", "fly_to", json!({"spot": "hatir_mining"})),
                                   call("start", "auto_mine", json!({"in_place": true}))]);
    assert_eq!(out["accepted"], json!(true));
}

#[test]
fn another_sector_changes_ship_here_first_then_jumps_there_and_starts() {
    // The user: where there is an outpost, change ship first; then the jumps.
    let dashboard = Dashboard::in_sector("51 BONAMIST");
    let out = run(&dashboard, "hatir_mining");
    assert_eq!(dashboard.routines(), ["ship_change", "travel", "fly_to", "auto_mine"]);
    assert_eq!(out["accepted"], json!(true));
    assert!(out["steps"].as_array().unwrap().contains(&json!({"travelled": "arrived", "hops": ["MUNINN", "HATIR"]})));
}

#[test]
fn exrun_mining_jumps_there_in_the_hel_flies_left_of_the_outpost_and_mines_in_place() {
    // The user (2026-12-25): "try exrun to the left from the outpost".
    let dashboard = Dashboard::in_sector("HATIR");
    let out = run(&dashboard, "exrun_mining");
    assert_eq!(dashboard.calls(), [call("start", "ship_change", json!({"ship": "Hel"})),
                                   call("start", "travel", json!({"sector": "276 EXRUN"})),
                                   call("start", "fly_to", json!({"spot": "exrun_mining"})),
                                   call("start", "auto_mine", json!({"in_place": true}))]);
    assert_eq!(out["accepted"], json!(true));
}

#[test]
fn a_failed_jump_ends_the_switch_before_any_routine_starts() {
    let dashboard = Dashboard { travel: "no_route", ..Dashboard::in_sector("51 BONAMIST") };
    let out = run(&dashboard, "hatir_mining");
    assert_eq!(outcome(&out), (json!(false), json!("no_route")));
    assert!(!dashboard.calls().contains(&call("start", "auto_mine", json!({}))));
}

#[test]
fn a_failed_ship_change_ends_the_switch_with_its_cause() {
    let dashboard = Dashboard { ship_change: "dock_not_offered", ..Dashboard::new() };
    let out = run(&dashboard, "bonamist_farm");
    assert_eq!(outcome(&out), (json!(false), json!("dock_not_offered")));
}

fn settled(switcher: &ActivitySwitch) -> Map<String, Value> {
    for _ in 0..100 {
        if switcher.snapshot()["running"] != json!(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    switcher.snapshot()
}

#[test]
fn the_dashboard_runs_one_switch_at_a_time_and_refuses_unknown_activities() {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let held = gate.clone();
    let switcher = ActivitySwitch::new(Arc::new(move || Arc::new(Dashboard { gate: Some(held.clone()), ..Dashboard::new() }) as Arc<dyn Client>));
    assert_eq!(switcher.begin(Some("nowhere"), None)["reason"], json!("unknown_activity"));
    assert_eq!(switcher.begin(Some("bonamist_farm"), None)["accepted"], json!(true));
    assert_eq!(switcher.begin(Some("hatir_mining"), None)["reason"], json!("switch_in_progress"));
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    let state = settled(&switcher);
    assert_eq!(state["outcome"]["reason"], json!("fly_to_the_spot"));
    assert_eq!(state["activities"]["hatir_mining"], json!("Hatir asteroid farm"));
    assert!(state["sectors"].as_array().unwrap().contains(&json!("51 BONAMIST")));
}

#[test]
fn the_panels_jump_runs_the_hops_alone() {
    let dashboard = Arc::new(Dashboard::new());
    let shared = dashboard.clone();
    let switcher = ActivitySwitch::new(Arc::new(move || shared.clone() as Arc<dyn Client>));
    assert_eq!(switcher.begin(None, Some("NOWHERE"))["reason"], json!("unknown_sector"));
    assert_eq!(switcher.begin(None, Some("HATIR"))["reason"], json!("jumping"));
    let state = settled(&switcher);
    assert_eq!(dashboard.calls(), [call("jump", "HATIR", Value::Null)], "no ship change, no routine");
    assert_eq!(state["outcome"]["steps"], json!([{"travelled": "arrived", "hops": ["MUNINN", "HATIR"]}]));
}

#[test]
fn a_client_error_ends_the_switch_with_its_kind_and_message() {
    struct Down;
    impl Client for Down {
        fn running(&self) -> Result<Option<String>, Exception> {
            Err(Exception::new("URLError", "<urlopen error [WinError 10061] refused>"))
        }
        fn stop(&self, _: &str) -> Result<Value, Exception> { unreachable!() }
        fn wait(&self, _: &str, _: f64) -> Result<Option<Value>, Exception> { unreachable!() }
        fn start(&self, _: &str, _: Map<String, Value>) -> Result<Value, Exception> { unreachable!() }
        fn jump(&self, _: &str) -> Result<Value, Exception> { unreachable!() }
    }
    let switcher = ActivitySwitch::new(Arc::new(|| Arc::new(Down) as Arc<dyn Client>));
    assert_eq!(switcher.begin(Some("hatir_mining"), None)["accepted"], json!(true));
    let state = settled(&switcher);
    assert_eq!(state["outcome"], json!({"accepted": false, "reason": "URLError: <urlopen error [WinError 10061] refused>"}));
    assert_eq!(state["steps"], json!([]), "no steps were taken");
}

fn day(timed: &[(&str, f64)], then: &str) -> Day {
    Day { timed: timed.iter().map(|(a, m)| (a.to_string(), *m)).collect(), then: then.into() }
}

#[test]
fn the_day_switches_each_part_after_its_minutes_and_leaves_the_last_running() {
    let dashboard = Arc::new(Dashboard::in_sector("SPECTRIS"));
    let shared = dashboard.clone();
    let switcher = ActivitySwitch::new(Arc::new(move || shared.clone() as Arc<dyn Client>));
    assert_eq!(switcher.begin_day(day(&[("spectris_farm", 0.002)], "gemino_farm"))["reason"], json!("day_started"));
    assert_eq!(switcher.begin(Some("hatir_mining"), None)["reason"], json!("switch_in_progress"));
    let state = settled(&switcher);
    let farms: Vec<String> = dashboard.routines().into_iter().filter(|r| r.ends_with("_farm")).collect();
    assert_eq!(farms, ["spectris_farm", "gemino_farm"]);
    assert_eq!(state["outcome"]["reason"], json!("last_part_running"));
    assert_eq!(state["outcome"]["parts"].as_array().unwrap().len(), 2);
}

#[test]
fn a_part_that_cannot_switch_ends_the_day_with_its_cause() {
    let dashboard = Arc::new(Dashboard { flight: "steering_failed", ..Dashboard::in_sector("SPECTRIS") });
    let shared = dashboard.clone();
    let switcher = ActivitySwitch::new(Arc::new(move || shared.clone() as Arc<dyn Client>));
    switcher.begin_day(day(&[("spectris_farm", 0.002)], "gemino_farm"));
    let state = settled(&switcher);
    assert_eq!(state["outcome"]["reason"], json!("steering_failed"));
    assert!(!dashboard.routines().iter().any(|r| r == "gemino_farm"), "no later part");
}

#[test]
fn the_day_file_names_known_activities_with_minutes_over_zero() {
    let file = std::env::temp_dir().join(format!("day-{}.json", std::process::id()));
    let plan = |text: &str| { std::fs::write(&file, text).unwrap(); day_plan(&file) };
    assert_eq!(plan(r#"{"timed": [{"activity": "spectris_farm", "minutes": 45}], "then": "gemino_farm"}"#),
               Ok(day(&[("spectris_farm", 45.0)], "gemino_farm")));
    assert_eq!(plan(r#"{"timed": [], "then": "gemino_farm"}"#), Ok(day(&[], "gemino_farm")));
    assert_eq!(plan(r#"{"timed": [{"activity": "spectris_farm", "minutes": 0}], "then": "gemino_farm"}"#),
               Err("day_file_invalid: minutes must be over 0".into()));
    assert_eq!(plan(r#"{"timed": [{"activity": "spectris_farm", "minutes": -5}], "then": "gemino_farm"}"#),
               Err("day_file_invalid: minutes must be over 0".into()));
    assert_eq!(plan(r#"{"timed": [{"activity": "ąę_farm", "minutes": 5}], "then": "gemino_farm"}"#),
               Err("day_file_unknown_activity: ąę_farm".into()));
    assert_eq!(plan(r#"{"timed": []}"#), Err("day_file_invalid: an activity is not a name".into()));
    assert!(plan("not json").unwrap_err().starts_with("day_file_invalid: "));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(day_plan(&file), Err("day_file_missing".into()));
    assert!(day_plan(&day_file()).is_ok(), "the shipped day reads");
}
