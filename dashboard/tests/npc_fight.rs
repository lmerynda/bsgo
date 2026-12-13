//! test_npc_fight.py: the squad fight loop with a fake dispatcher; no native window or game calls.
//!
//! Targets come from squadmates' target buttons; G and F stay on while a target lives, read
//! back off the weapon slots' outline (faked by `Scene::slot_states`). Elsewhere:
//! test_a_stop_after_guns_on_still_delivers_the_off_press is in tests/manual_routines_programs.rs; the
//! two controller cases are in tests/manual_assist.rs.

#[path = "support/key_dispatcher.rs"]
mod key_dispatcher;

use bsgo::combat_log::combat_log_tab_point;
use bsgo::exception::Exception;
use bsgo::npc_fight::{FrameFn, NpcFightOptions, run_npc_fight};
use bsgo::pil;
use bsgo::ship::{Dispatcher, Observe};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::weapon_slots::SlotState;
use image::RgbImage;
use indexmap::IndexMap;
use key_dispatcher::KeyDispatcher;
use serde_json::{Map, Number, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-npc-fight-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn npc(hp: i64, distance: i64) -> Map<String, Value> {
    json!({"present": true, "kind": null, "current_hp": hp, "max_hp": 2000, "distance": distance}).as_object().unwrap().clone()
}

const GUNS: [u8; 2] = [1, 8]; // the Gemino loadout: lasers in 1 and 8
const ROCKETS: [u8; 6] = [2, 3, 4, 5, 6, 7];

fn point(slot: i64) -> (i64, i64) {
    (300 + slot, 200 + slot)
}

fn data(name: &str) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("tools/offline-bot/bsgo_offline/data/combat-log").join(name);
    image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8()
}

/// support.ChatScreen: a 4K frame's chat from real captures; reward lines once `paid` names them.
struct Chat {
    tab: String,
    tab_clicks: usize,
}

/// Fake feed: squadmates' buttons at fixed points; a click selects that squadmate's target.
struct Scene {
    targets: BTreeMap<i64, Map<String, Value>>,
    buttons: Buttons,
    selected: Option<i64>,
    sequence: u64,
    clicks: Vec<i64>,
    hull: i64,
    keys: Option<Arc<Mutex<Vec<String>>>>,
    seen: usize,
    /// What the slot outlines show: G, F.
    on: [bool; 2],
    repair_clicks: Vec<(i64, i64)>,
    rescaled: bool,
    chat: Option<Chat>,
}

type Buttons = Box<dyn Fn(&Scene) -> Vec<i64> + Send>;
type Shared = Arc<Mutex<Scene>>;

fn lock(scene: &Shared) -> MutexGuard<'_, Scene> {
    scene.lock().unwrap_or_else(|e| e.into_inner())
}

impl Scene {
    fn new(targets: Vec<(i64, Map<String, Value>)>) -> Scene {
        let slots: Vec<i64> = targets.iter().map(|t| t.0).collect();
        Scene { targets: targets.into_iter().collect(), buttons: Box::new(move |_| slots.clone()), selected: None, sequence: 0,
                clicks: Vec::new(), hull: 5005, keys: None, seen: 0, on: [false; 2], repair_clicks: Vec::new(), rescaled: false,
                chat: None }
    }

    fn keys(&self) -> Vec<String> {
        self.keys.as_ref().map_or(Vec::new(), |k| k.lock().unwrap().clone())
    }

    fn count(&self, key: &str) -> usize {
        self.keys().iter().filter(|k| *k == key).count()
    }

    /// G and F toggle what they fire; the game clears both when the selected target dies.
    fn slot_states(&mut self) -> BTreeMap<u8, SlotState> {
        let keys = self.keys();
        for key in &keys[self.seen..] {
            match key.as_str() {
                "G" => self.on[0] = !self.on[0],
                "F" => self.on[1] = !self.on[1],
                _ => {}
            }
        }
        self.seen = keys.len();
        let card = self.selected.and_then(|s| self.targets.get(&s));
        if card.is_none_or(|c| c.get("current_hp") == Some(&json!(0))) {
            self.on = [false; 2];
        }
        let lit: Vec<u8> = [(self.on[0], &GUNS[..]), (self.on[1], &ROCKETS[..])].iter()
            .filter(|(on, _)| *on).flat_map(|(_, slots)| slots.iter().copied()).collect();
        (1..=8).map(|slot| (slot, SlotState { active: lit.contains(&slot), in_arc: true, reach: false })).collect()
    }

    fn chat_frame(&self) -> RgbImage {
        let mut canvas = RgbImage::new(3840, 2160);
        let chat = self.chat.as_ref().unwrap();
        pil::paste(&mut canvas, &data(&format!("tabs-{}.png", chat.tab)), 0, 2020);
        let paid = self.targets[&1]["current_hp"] == json!(0);
        if chat.tab != "wing" && paid {
            pil::paste(&mut canvas, &data("line-titanium-8826.png"), 105, 1700);
        }
        canvas
    }

    fn click(&mut self, at: (i64, i64)) {
        let tab = self.chat.as_ref().map(|_| combat_log_tab_point(&self.chat_frame(), None));
        if let Some(chat) = self.chat.as_mut() && tab == Some(at) {
            chat.tab = "combat-log".into();
            chat.tab_clicks += 1;
            return;
        }
        match (1..10).find(|slot| point(*slot) == at) {
            None => self.repair_clicks.push(at),
            Some(slot) => {
                self.selected = Some(slot);
                self.clicks.push(slot);
            }
        }
    }

    fn snapshot(&mut self) -> Snapshot {
        self.sequence += 1;
        let at = bsgo::clock::monotonic();
        let slots = (self.buttons)(self);
        let card = self.selected.and_then(|s| self.targets.get(&s)).cloned();
        let mut fields = IndexMap::new();
        let buttons: Vec<Value> = slots.iter().map(|s| json!({"slot": s, "point": [point(*s).0, point(*s).1]})).collect();
        fields.insert("squad_targets".into(), if self.rescaled { FieldValue::invalid(at, Some("unreadable")).unwrap() } else {
            FieldValue::new(json!({"buttons": buttons, "reason": null}), at).unwrap()
        });
        fields.insert("distance".into(), match &card {
            Some(card) => FieldValue::new(card["distance"].clone(), at).unwrap(),
            None => FieldValue::invalid(at, Some("unreadable")).unwrap(),
        });
        fields.insert("asteroid_selected".into(), FieldValue::new(json!(false), at).unwrap());
        fields.insert("selected_target".into(), FieldValue::new(card.map_or(json!({"present": null}), Value::Object), at).unwrap());
        fields.insert("hull_current".into(), FieldValue::new(json!(self.hull), at).unwrap());
        fields.insert("hull_max".into(), FieldValue::new(json!(5005), at).unwrap());
        fields.insert("hud_scale".into(), FieldValue::new(json!({"scale": 1.0}), at).unwrap());
        if self.rescaled {
            fields.insert("hud_layout".into(), FieldValue::new(json!({"status": "mismatch"}), at).unwrap());
        }
        Snapshot::new(self.sequence, 1, self.sequence, at, at, "largehud-20261003", (2560, 1440), fields)
    }
}

type StopWhen = Box<dyn FnMut(&mut Scene) -> bool + Send>;

struct Run {
    timeout: f64,
    fail_on: Option<&'static str>,
    stop_when: Option<StopWhen>,
}

impl Run {
    fn new() -> Run {
        Run { timeout: 6.0, fail_on: None, stop_when: None }
    }

    fn until(mut self, stop_when: impl FnMut(&mut Scene) -> bool + Send + 'static) -> Run {
        self.stop_when = Some(Box::new(stop_when));
        self
    }
}

fn run_squad(directory: &Scratch, scene: &Shared, run: Run, adjust: impl FnOnce(&mut NpcFightOptions))
             -> (Map<String, Value>, Vec<String>) {
    let stop = directory.0.join("stop.request");
    let deadline = bsgo::clock::monotonic() + run.timeout;
    let made: Arc<Mutex<Option<Arc<KeyDispatcher>>>> = Arc::default();
    let (factory_scene, factory_made, fail_on) = (scene.clone(), made.clone(), run.fail_on);
    let factory = Box::new(move |backend, _journal| {
        let clicked = factory_scene.clone();
        let dispatcher = KeyDispatcher::failing(backend, Some(Arc::new(move |at| lock(&clicked).click(at))), Arc::default(), fail_on);
        lock(&factory_scene).keys = Some(dispatcher.keys.clone());
        *factory_made.lock().unwrap() = Some(dispatcher.clone());
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    let (observed, stop_file) = (scene.clone(), stop.clone());
    let stop_when = Mutex::new(run.stop_when);
    let observe: Observe = Arc::new(move || {
        let mut scene = lock(&observed);
        let asked = stop_when.lock().unwrap().as_mut().is_some_and(|f| f(&mut scene));
        if asked || bsgo::clock::monotonic() > deadline {
            std::fs::write(&stop_file, "done").unwrap();
        }
        Ok(Some(Arc::new(scene.snapshot())))
    });
    let mut options = NpcFightOptions::new(factory, Map::new(), "largehud-20261003", (2560, 1440), &stop, Some(observe));
    options.scope = "synthetic".into();
    options.gap = (0.05, 0.05);
    options.delay = (0.2, 0.2);
    options.confirm_timeout = 0.6;
    options.settle = 0.0;
    options.frame = Some(Arc::new(|| Ok(Some(RgbImage::new(2560, 1440)))));
    options.gun_slots = GUNS.to_vec();
    options.rocket_slots = ROCKETS.to_vec();
    let slots = scene.clone();
    options.slot_states = Arc::new(move |_image, _scale| lock(&slots).slot_states());
    adjust(&mut options);
    let result = run_npc_fight(&directory.0.join("run"), options).unwrap();
    let keys = made.lock().unwrap().as_ref().map_or(Vec::new(), |d| d.keys());
    (result, keys)
}

fn shared(scene: Scene) -> Shared {
    Arc::new(Mutex::new(scene))
}

fn s(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

#[test]
fn a_fight_switches_the_chat_to_combat_log_and_records_what_a_kill_paid() {
    let mut scene = Scene::new(vec![(1, npc(2000, 900))]);
    scene.chat = Some(Chat { tab: "wing".into(), tab_clicks: 0 });
    let scene = shared(scene);
    let directory = Scratch::new();
    let rewards = directory.0.join("rewards.jsonl");
    let framed = scene.clone();
    let frame: FrameFn = Arc::new(move || Ok(Some(lock(&framed).chat_frame())));
    let (result, _) = run_squad(&directory, &scene, Run::new().until(move |s| {
        if s.on[1] {
            s.targets.get_mut(&1).unwrap().insert("current_hp".into(), json!(0));
        }
        std::fs::read_to_string(&rewards).is_ok_and(|text| text.contains("\"amount\""))
    }), |o| {
        o.frame = Some(frame);
        o.frame_size = (3840, 2160);
    });
    assert_eq!(lock(&scene).chat.as_ref().unwrap().tab_clicks, 1);
    assert_eq!(result["rewards"]["totals"], json!({"Titanium": 8826}));
}

#[test]
fn squad_fires_at_the_first_target_in_range_and_skips_the_rest() {
    let scene = shared(Scene::new(vec![(1, npc(2000, 3100)), (3, npc(2000, 900)), (6, npc(2000, 600))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.on[1]), |o| o.stall_seconds = 5.0);
    assert_eq!(result["state"], json!("recorded"), "{result:?}");
    assert_eq!(lock(&scene).clicks, [1, 3], "slot 6 is never tried once slot 3 is in range");
    assert_eq!(keys[..4], s(&["click", "click", "G", "F"]));
    let last = &result["last_target"];
    assert_eq!((&last["slot"], &last["distance"], &last["fire"]), (&json!(3), &json!(900), &json!(true)));
    assert_eq!(last["tried"], json!([{"slot": 1, "reason": "out_of_range", "distance": 3100}]));
}

#[test]
fn weapons_stay_on_while_the_target_loses_hp_and_nothing_is_pressed_when_it_dies() {
    // The user: keep weapons on for as long as there is a target to shoot.
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let mut looks = 0;
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(move |s| {
        looks += 1;
        let target = s.targets.get_mut(&2).unwrap();
        let hp = target["current_hp"].as_i64().unwrap();
        if s.on[0] {
            target.insert("current_hp".into(), json!((hp - 400).max(0)));
        }
        target["current_hp"] == json!(0) && looks > 12
    }), |o| o.stall_seconds = 5.0);
    assert_eq!(keys.iter().filter(|k| *k != "click").cloned().collect::<Vec<_>>(), s(&["G", "F"]),
               "on once; the kill stops them in the game");
    assert!(result["last_target"]["tried"].as_array().unwrap().contains(&json!({"slot": 2, "reason": "dead", "distance": 900})),
            "its button outlived the kill: checked, not fired at: {result:?}");
    assert_eq!(result["kills"], json!(1));
    assert_eq!((&result["guns_left_on"], &result["rockets_left_on"]), (&json!(false), &json!(false)));
}

#[test]
fn a_toggle_the_game_dropped_mid_fight_goes_back_on() {
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let mut dropped = false;
    let (_, keys) = run_squad(&directory, &scene, Run::new().until(move |s| {
        if s.on[1] && !dropped {
            dropped = true;
            s.on[1] = false; // the game cleared it (a reload, a switch)
        }
        let target = s.targets.get_mut(&2).unwrap();
        let hp = target["current_hp"].as_i64().unwrap();
        target.insert("current_hp".into(), json!(hp - 50));
        s.keys.is_some() && s.count("F") >= 2
    }), |o| o.stall_seconds = 5.0);
    assert_eq!(keys[..4], s(&["click", "G", "F", "F"]), "only F is pressed again");
}

#[test]
fn a_target_given_up_alive_has_its_weapons_switched_off() {
    // Slot 1's target never loses HP; the weapons would keep firing at it after the next pick.
    let scene = shared(Scene::new(vec![(1, npc(2000, 900)), (3, npc(1800, 900))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.clicks.len() >= 2), |o| o.stall_seconds = 0.4);
    assert_eq!(result["outcomes"]["no_damage"], json!(1), "{result:?}");
    assert_eq!(keys[..5], s(&["click", "G", "F", "G", "F"]), "on, then off when given up");
    assert_eq!(lock(&scene).clicks[..2], [1, 3], "the next pass starts after the abandoned squadmate");
}

#[test]
fn a_stop_mid_fight_still_switches_the_weapons_off() {
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.on[0] && s.on[1]), |o| o.stall_seconds = 5.0);
    assert_eq!(keys, s(&["click", "G", "F", "G", "F"]));
    assert_eq!((&result["guns_left_on"], &result["rockets_left_on"]), (&json!(false), &json!(false)));
    assert_eq!(result["cancel_requested"], json!(true));
}

#[test]
fn without_a_loadout_it_keeps_its_own_record_of_the_toggles() {
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let (_, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.keys.is_some() && s.count("F") >= 1), |o| {
        o.stall_seconds = 5.0;
        o.gun_slots.clear();
        o.rocket_slots.clear();
    });
    assert_eq!(keys, s(&["click", "G", "F", "G", "F"]));
}

#[test]
fn a_hull_1000_below_full_clicks_the_repair() {
    let mut scene = Scene::new(vec![]);
    scene.hull = 3800;
    let scene = shared(scene);
    let directory = Scratch::new();
    let (result, _) = run_squad(&directory, &scene, Run { timeout: 1.0, ..Run::new() }, |_| {});
    assert_eq!(lock(&scene).repair_clicks, [(2560 - 333, 1440 - 111)]);
    assert_eq!(result["repairs"], json!(1));
}

#[test]
fn auto_repair_off_never_clicks_it() {
    let mut scene = Scene::new(vec![]);
    scene.hull = 3800;
    let scene = shared(scene);
    let directory = Scratch::new();
    run_squad(&directory, &scene, Run { timeout: 1.0, ..Run::new() }, |o| o.repair_enabled = Arc::new(|| false));
    assert!(lock(&scene).repair_clicks.is_empty());
}

#[test]
fn squad_button_gone_after_a_click_is_not_clicked() {
    // Slot 3's squadmate drops their target while slot 1 is being checked.
    let mut scene = Scene::new(vec![(1, npc(2000, 3100)), (3, npc(2000, 900)), (6, npc(2000, 1500))]);
    scene.buttons = Box::new(|s| if s.clicks.is_empty() { vec![1, 3, 6] } else { vec![1, 6] });
    let scene = shared(scene);
    let directory = Scratch::new();
    let (result, _) = run_squad(&directory, &scene, Run::new().until(|s| s.on[1]), |o| o.stall_seconds = 5.0);
    assert_eq!(lock(&scene).clicks, [1, 6]);
    let reasons: Vec<Value> = result["last_target"]["tried"].as_array().unwrap().iter().map(|r| r["reason"].clone()).collect();
    assert_eq!(reasons, [json!("out_of_range"), json!("button_gone")]);
    assert_eq!(result["last_target"]["slot"], json!(6));
}

#[test]
fn squad_with_nothing_in_range_pauses_and_starts_over() {
    let scene = shared(Scene::new(vec![(1, npc(2000, 3100)), (2, npc(2000, 4000))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.clicks.len() >= 4), |_| {});
    assert_eq!(lock(&scene).clicks[..4], [1, 2, 1, 2]);
    assert!(!keys.contains(&"G".to_string()));
    assert!(result["skipped"]["no_squad_target_in_range"].as_i64().unwrap_or(0) >= 1, "{result:?}");
    assert_eq!(result["reason"], json!("stopped"));
}

#[test]
fn squad_without_buttons_never_clicks() {
    let scene = shared(Scene::new(vec![]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.sequence >= 3), |_| {});
    assert!(keys.is_empty());
    assert!(result["skipped"]["no_squad_targets"].as_i64().unwrap_or(0) >= 1, "{result:?}");
    assert_eq!(result["last_target"]["reason"], json!("no_squad_targets"));
}

#[test]
fn rescaled_hud_is_the_skip_reason() {
    let mut scene = Scene::new(vec![]);
    scene.rescaled = true;
    let scene = shared(scene);
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.sequence >= 3), |_| {});
    assert!(keys.is_empty());
    assert_eq!(result["last_target"]["reason"], json!("hud_layout_mismatch"));
}

#[test]
fn a_lost_focus_is_brought_back_and_the_fight_goes_on() {
    // Live, a lost focus ended the run; the user: the app should bring the focus back.
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let checks = Arc::new(Mutex::new(0));
    let counted = checks.clone();
    let (result, keys) = run_squad(&directory, &scene, Run::new().until(|s| s.on[1]), |o| {
        o.stall_seconds = 5.0;
        o.focused = Some(Arc::new(move || {
            let mut n = counted.lock().unwrap();
            *n += 1;
            *n > 3 // away for the first checks, then back in front
        }));
    });
    assert_eq!(keys[..3], s(&["click", "G", "F"]));
    assert!(!result["reason"].as_str().unwrap().contains("game_window_not_in_front"), "{result:?}");
    assert!(*checks.lock().unwrap() > 3);
}

#[test]
fn a_focus_that_never_comes_back_ends_the_run_with_its_cause() {
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run::new(), |o| {
        o.focused = Some(Arc::new(|| false));
        o.focus_wait = 0.6;
    });
    assert_eq!(result["state"], json!("blocked"));
    assert!(result["reason"].as_str().unwrap().contains("game_window_not_in_front"), "{result:?}");
    assert!(keys.is_empty());
}

#[test]
fn refused_key_ends_the_loop_with_its_cause() {
    let scene = shared(Scene::new(vec![(2, npc(2000, 900))]));
    let directory = Scratch::new();
    let (result, keys) = run_squad(&directory, &scene, Run { fail_on: Some("G"), ..Run::new() }, |o| o.stall_seconds = 5.0);
    assert_eq!(result["state"], json!("blocked"));
    assert!(result["reason"].as_str().unwrap().contains("Target window is not foreground"), "{result:?}");
    assert_eq!(keys, s(&["click"]));
}

#[test]
fn a_stop_while_waiting_for_a_fresh_image_ends_the_run_as_stopped() {
    let directory = Scratch::new();
    let stop = directory.0.join("stop.request");
    let stop_file = stop.clone();
    let observe: Observe = Arc::new(move || {
        std::fs::write(&stop_file, "done").unwrap();
        Ok(None)
    });
    let factory = Box::new(|backend, _journal| Ok(KeyDispatcher::new(backend, None, Arc::default()) as Arc<dyn Dispatcher>));
    let mut options = NpcFightOptions::new(factory, Map::new(), "p", (2560, 1440), &stop, Some(observe));
    options.scope = "synthetic".into();
    let result = run_npc_fight(&directory.0.join("run"), options).unwrap();
    assert_eq!((&result["state"], &result["reason"]), (&json!("recorded"), &json!("stopped")));
}

fn dumps(value: &Value) -> String {
    bsgo::pyjson::dumps(value, bsgo::pyjson::DEFAULT).unwrap()
}

/// The result, report, manifest and status a Python run wrote with these arguments (three
/// looks without an image, then a stop), byte for byte; times and ids left out.
#[test]
fn result_report_and_status_are_written_as_python_writes_them() {
    let directory = Scratch::new();
    let stop = directory.0.join("stop");
    let (stop_file, looks) = (stop.clone(), Arc::new(Mutex::new(0)));
    let observe: Observe = Arc::new(move || {
        let mut n = looks.lock().unwrap();
        *n += 1;
        if *n > 3 {
            std::fs::write(&stop_file, "x").unwrap();
        }
        Ok(None)
    });
    let factory = Box::new(|backend, _journal| Ok(KeyDispatcher::new(backend, None, Arc::default()) as Arc<dyn Dispatcher>));
    let mut configuration = Map::new();
    configuration.insert("a".into(), json!(1));
    let mut options = NpcFightOptions::new(factory, configuration, "p", (2560, 1440), &stop, Some(observe));
    options.scope = "synthetic".into();
    options.stats_directory = Some(directory.0.join("stats"));
    options.confirm_timeout = 0.2;
    let mut result = run_npc_fight(&directory.0.join("run"), options).unwrap();
    assert_eq!(result.shift_remove("run_id").unwrap().as_str().unwrap().len(), 32);
    assert_eq!(dumps(&Value::Object(result)), concat!(
        r#"{"state": "recorded", "reason": "stopped", "cycles": 0, "presses": {"G": 0, "F": 0}, "clicks": 0, "guns_left_on": false, "#,
        r#""rockets_left_on": false, "cancel_requested": true, "fired": 0, "skipped": {"no_fresh_image": 1}, "#,
        r#""last_target": {"fire": false, "reason": "no_fresh_image"}, "kills": 0, "outcomes": {}, "engaged": null, "#,
        r#""last_outcome": null, "repairs": 0, "weapons": null, "unverified": ["target_kind", "target_hostility", "hits", "kills"], "#,
        r#""rewards": {"totals": {}, "lines": 0, "tab_at_start": null, "switched": false, "tab_left": 0, "hud_scale": null}, "#,
        r#""stats_error": null, "shutdown": {"dispatcher": true, "input_idle": true, "recognition": true, "source": true}, "#,
        r#""complete_diagnostics": true}"#));
    let read = |name: &str| -> Value { serde_json::from_str(&std::fs::read_to_string(directory.0.join("run").join(name)).unwrap()).unwrap() };
    let report = read("report.json");
    assert_eq!(report.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), s(&["run_id", "mode", "sampled_utc",
        "sampled_monotonic", "execution", "observation", "last_retained_frame", "control", "runtime", "preflight", "worker",
        "latest_observation_sequence", "input_pending", "input_history", "input_delivery_read_error", "actions", "frames", "trace",
        "diagnostic_journal_dropped", "status_write_errors", "status_write_error", "result", "error", "shutdown",
        "complete_diagnostics", "input_requests", "lifecycle", "ended_utc"]));
    let mut status = report["execution"]["loop"].clone();
    assert!(status["run_seconds"].as_f64().unwrap() < 5.0);
    status["run_seconds"] = json!(0.2);
    assert_eq!(dumps(&status), concat!(
        r#"{"step": "pause", "cycles": 0, "fired": 0, "skipped": 1, "checked": true, "last": {"fire": false, "reason": "no_fresh_image"}, "#,
        r#""gap_ms": [100, 500], "pause_s": [1.0, 2.0], "max_range": 2500, "kills": 0, "bursts": 0, "selector": "squad", "clicks": 0, "#,
        r#""weapons": null, "engaged": null, "last_outcome": null, "repairs": 0, "stall_s": 8.0, "run_seconds": 0.2, "engaged_targets": 0}"#));
    let mut configuration = read("manifest.json")["configuration"].clone();
    let cancel_file = configuration["cancel_file"].as_str().unwrap().to_string();
    assert!(cancel_file.ends_with(r"\stop") && !cancel_file.starts_with(r"\\?\"), "{cancel_file}");
    configuration["cancel_file"] = json!("X");
    assert_eq!(dumps(&configuration), concat!(r#"{"a": 1, "keys": ["G", "F"], "gap_seconds": [0.1, 0.5], "delay_seconds": [1.0, 2.0], "#,
        r#""cancel_file": "X", "max_range": 2500, "gun_slots": [], "rocket_slots": []}"#));
    assert_eq!(std::fs::read_dir(directory.0.join("stats")).unwrap().count(), 1, "one day's stats file");
}

#[test]
fn bounds_are_validated() {
    // Python also refused a non-pair ("1-2"); a `(f64, f64)` cannot be one.
    let directory = Scratch::new();
    let options = |observe: Option<Observe>| {
        let factory = Box::new(|_backend, _journal| -> Result<Arc<dyn Dispatcher>, Exception> { unreachable!() });
        NpcFightOptions::new(factory, Map::new(), "p", (1, 1), directory.0.join("x"), observe)
    };
    let error = run_npc_fight(&directory.0.join("bad"), options(None)).unwrap_err();
    assert_eq!(error, Exception::value("squad_selector_needs_observation"));
    let observe: Observe = Arc::new(|| Ok(None));
    for (delay, gap, name) in [((0.0, 1.0), (0.1, 0.5), "delay"), ((2.0, 1.0), (0.1, 0.5), "delay"), ((1.0, 11.0), (0.1, 0.5), "delay"),
                               ((1.0, 2.0), (0.0, 0.3), "gap"), ((1.0, 2.0), (0.3, 0.1), "gap"), ((1.0, 2.0), (1.0, 6.0), "gap"),
                               ((f64::NAN, 2.0), (0.1, 0.5), "delay")] {
        let mut o = options(Some(observe.clone()));
        (o.delay, o.gap) = (delay, gap);
        assert_eq!(run_npc_fight(&directory.0.join("bad"), o).unwrap_err(), Exception::value(name), "{delay:?} {gap:?}");
    }
    for range in [Number::from(0), Number::from(20001), Number::from_f64(-1.0).unwrap()] {
        let mut o = options(Some(observe.clone()));
        o.max_range = range;
        assert_eq!(run_npc_fight(&directory.0.join("bad"), o).unwrap_err(), Exception::value("max_range"));
    }
    let mut o = options(Some(observe.clone()));
    o.scope = "live".into();
    assert_eq!(run_npc_fight(&directory.0.join("bad"), o).unwrap_err(), Exception::value("scope"));
    assert!(!directory.0.join("bad").exists(), "nothing is written before the arguments are checked");
}
