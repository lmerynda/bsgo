//! test_spectris_farm.py: one target at a time, every rocket (F) and every gun (G) on it, platforms
//! first. A fake scene stands in for the game: markers, squad buttons and slot outlines come from
//! `Readers` (where Python patched the readers), clicks and keys from the KeyDispatcher.
//!
//! test_f_that_turned_the_rockets_off_is_pressed_again_for_the_next_target called `farm.fire` on a
//! fake ship; here the same scene runs through the farm (rockets already locked on a hidden target,
//! F toggling them off), which is what that call reproduced.

#[path = "support/key_dispatcher.rs"]
mod key_dispatcher;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::Duration;
use bsgo::combat_log::combat_log_tab_point;
use bsgo::pil;
use bsgo::program::RunOptions;
use bsgo::ship::{Dispatcher, Frame, Observe};
use bsgo::spectris_farm::{MarkersFn, SpectrisFarm, SpectrisFarmOptions, Target, run_spectris_farm};
use bsgo::spectris_vision::Colour;
use bsgo::state::{FieldValue, Snapshot};
use bsgo::weapon_slots::SlotState;
use image::{Rgb, RgbImage};
use indexmap::IndexMap;
use key_dispatcher::{KeyDispatcher, Scratch};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const ROCKETS: [u8; 3] = [1, 2, 3]; // the farm fit (loadout.FARM_*)
const GUNS: [u8; 5] = [4, 5, 6, 7, 8];
const INF: f64 = f64::INFINITY;

type P = (i64, i64);

#[derive(Clone)]
struct T {
    max_hp: i64,
    hp: f64,
    distance: Option<i64>,
    label_distance: Option<i64>,
    dps: f64,
    colour: &'static str,
    hidden: bool,
    out_of_arc: bool,
    range_unread: bool,
    squad_slot: Option<i64>,
    hit: bool,
}

fn t(max_hp: i64) -> T {
    T { max_hp, hp: max_hp as f64, distance: None, label_distance: None, dps: 600.0, colour: "yellow", hidden: false,
        out_of_arc: false, range_unread: false, squad_slot: None, hit: false }
}

impl T {
    // A damaged NPC has already engaged. Fresh ones inside 1500 m are intentionally skipped.
    fn engaged(mut self) -> T {
        self.hp -= 1.0;
        self
    }
    fn at(mut self, distance: i64) -> T {
        self.distance = Some(distance);
        self
    }
    fn dps(mut self, dps: f64) -> T {
        self.dps = dps;
        self
    }
    fn label(mut self, distance: i64) -> T {
        self.label_distance = Some(distance);
        self
    }
    fn blue(mut self) -> T {
        self.colour = "blue";
        self
    }
    fn hidden(mut self) -> T {
        self.hidden = true;
        self
    }
    fn squad(mut self, slot: i64) -> T {
        self.squad_slot = Some(slot);
        self
    }
}

fn data(name: &str) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/combat-log").join(name);
    image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8()
}

/// support.ChatScreen: the chat's tabs from real captures; a reward line once the first target died.
struct Chat {
    tab: String,
    tab_clicks: usize,
}

/// Targets at screen points around the parked ship.
///
/// A click on a target's marker selects it; anywhere else steers (counted). F locks every rocket
/// slot on the selection (a target `out_of_arc` lights no rocket gold, and the rockets do not lock);
/// each locked rocket does `dps` / 3 damage per second. With `f_toggles`, F while rockets fire turns
/// them all off instead. G locks the guns on the selection, or turns them off while they fire (no
/// damage of their own). A dead target frees every slot on it: the game clears both toggles.
struct Scene {
    targets: IndexMap<P, T>,
    selected: Option<P>,
    hull: f64,
    steers: usize,
    slots: BTreeMap<u8, P>,
    seen_keys: usize,
    clock: f64,
    hud_scale: f64,
    sequence: u64,
    keys: Option<Arc<Mutex<Vec<String>>>>,
    buttons: Option<key_dispatcher::Buttons>,
    repair_point: Option<P>,
    repair_to: Option<f64>,
    repairs: Option<usize>,
    clicks: Vec<P>,
    lit: Vec<u8>,
    tinted: bool,
    f_toggles: bool,
    hull_loss: f64,
    hull_unread_until: f64,
    hull_gone_at: f64,
    back_after_a_moment: bool,
    chat: Option<Chat>,
    /// Launchers whose ammo pool is empty: F lights every rocket slot but these.
    dry: Vec<u8>,
}

type Shared = Arc<Mutex<Scene>>;

fn lock(scene: &Shared) -> MutexGuard<'_, Scene> {
    scene.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> f64 {
    bsgo::clock::monotonic()
}

impl Scene {
    fn new(targets: Vec<(P, T)>) -> Scene {
        Scene { targets: targets.into_iter().collect(), selected: None, hull: 5005.0, steers: 0, slots: BTreeMap::new(),
                seen_keys: 0, clock: now(), hud_scale: 1.0, sequence: 0, keys: None, buttons: None, repair_point: None,
                repair_to: None, repairs: None, clicks: Vec::new(), lit: Vec::new(), tinted: false, f_toggles: false,
                hull_loss: 0.0, hull_unread_until: 0.0, hull_gone_at: INF, back_after_a_moment: false, chat: None, dry: Vec::new() }
    }

    fn hull(mut self, hull: f64) -> Scene {
        self.hull = hull;
        self
    }

    fn keys(&self) -> Vec<String> {
        self.keys.as_ref().map_or(Vec::new(), |k| k.lock().unwrap().clone())
    }

    fn fired(&self) -> Vec<String> {
        self.keys().into_iter().filter(|k| k != "click").collect()
    }

    fn hp(&self, point: P) -> f64 {
        self.targets[&point].hp
    }

    fn chat_frame(&self) -> RgbImage {
        let mut canvas = RgbImage::new(3840, 2160);
        let chat = self.chat.as_ref().unwrap();
        pil::paste(&mut canvas, &data(&format!("tabs-{}.png", chat.tab)), 0, 2020);
        if chat.tab != "wing" && self.targets[0].hp <= 0.0 {
            pil::paste(&mut canvas, &data("line-titanium-8826.png"), 105, 1700);
        }
        canvas
    }

    fn click(&mut self, point: P) {
        let tab = self.chat.as_ref().map(|_| combat_log_tab_point(&self.chat_frame(), None));
        if let Some(chat) = self.chat.as_mut() && tab == Some(point) {
            chat.tab = "combat-log".into();
            chat.tab_clicks += 1;
            return;
        }
        self.clicks.push(point);
        if Some(point) == self.repair_point {
            self.repairs = Some(self.repairs.unwrap_or(0) + 1);
            self.hull = self.repair_to.unwrap_or(self.hull);
            return;
        }
        if self.targets.get(&point).is_some_and(|t| t.hp > 0.0) {
            self.selected = Some(point);
        } else {
            self.steers += 1;
        }
    }

    fn selected(&self) -> Option<&T> {
        self.selected.and_then(|p| self.targets.get(&p))
    }

    fn lock_on(&mut self, slots: &[u8]) {
        for slot in slots {
            self.slots.insert(*slot, self.selected.unwrap());
        }
    }

    fn tick(&mut self) {
        let at = now();
        let dt = at - self.clock;
        self.clock = at;
        let keys = self.keys();
        for key in &keys[self.seen_keys.min(keys.len())..] {
            match key.as_str() {
                "C" => self.selected = None,
                "F" if self.selected.is_some() => {
                    if self.f_toggles && ROCKETS.iter().any(|s| self.slots.contains_key(s)) {
                        for slot in ROCKETS {
                            self.slots.remove(&slot);
                        }
                    } else if !self.selected().unwrap().out_of_arc {
                        let loaded: Vec<u8> = ROCKETS.into_iter().filter(|s| !self.dry.contains(s)).collect();
                        self.lock_on(&loaded);
                    }
                }
                "G" if self.selected.is_some() => {
                    if GUNS.iter().any(|s| self.slots.contains_key(s)) {
                        for slot in GUNS {
                            self.slots.remove(&slot);
                        }
                    } else {
                        self.lock_on(&GUNS);
                    }
                }
                _ => {}
            }
        }
        self.seen_keys = keys.len();
        for (slot, point) in self.slots.clone() {
            if ROCKETS.contains(&slot) {
                let target = self.targets.get_mut(&point).unwrap();
                target.hp -= target.dps * dt / 3.0;
                target.hit = true;
            }
        }
        for (slot, point) in self.slots.clone() {
            let target = self.targets.get_mut(&point).unwrap();
            if target.hp <= 0.0 {
                target.hp = 0.0;
                self.slots.remove(&slot);
            }
        }
        if self.selected().is_some_and(|t| t.hp <= 0.0) {
            self.selected = None;
        }
        self.hull -= self.hull_loss * dt; // an attacker the farm has not hit yet
    }

    fn observe(&mut self) -> Snapshot {
        self.tick();
        let at = now();
        if self.back_after_a_moment && at > self.hull_gone_at + 0.8 {
            self.hull_gone_at = INF;
        }
        let card = match self.selected() {
            Some(t) => json!({"present": true, "kind": null, "current_hp": bsgo::pyjson::round_int(t.hp), "max_hp": t.max_hp,
                              "distance": if t.range_unread { Value::Null } else { json!(t.distance.unwrap_or(2500)) }}),
            None => json!({"present": null}),
        };
        // Before `hull_unread_until` the hull reads nothing, as before the HUD factor is confirmed.
        // From `hull_gone_at` on the HUD is gone (the game lost its server, say).
        let unread = at < self.hull_unread_until || at >= self.hull_gone_at;
        let values = [("hull_current", if unread { Value::Null } else { json!(self.hull) }),
                      ("hull_max", if unread { Value::Null } else { json!(5005) }), ("selected_target", card),
                      ("hud_scale", json!({"scale": self.hud_scale}))];
        let fields: IndexMap<String, FieldValue> = values.into_iter().map(|(k, v)| (k.to_string(), FieldValue::new(v, at).unwrap())).collect();
        self.sequence += 1;
        let mut row = Snapshot::new(self.sequence, 1, self.sequence, at, at, "test", (2650, 1883), fields);
        row.window_id = "42:17".into();
        row
    }

    fn markers(&self, colour: Colour) -> Vec<Value> {
        self.targets.iter().filter(|(_, t)| t.hp > 0.0 && !t.hidden && t.colour == colour.name())
            .map(|(p, t)| json!({"x": p.0, "y": p.1, "distance": t.label_distance.or(t.distance).unwrap_or(2500), "label": null}))
            .collect()
    }

    /// Squadmates' target buttons: a target with `squad_slot` shows one at its point.
    fn squad(&self) -> Map<String, Value> {
        let buttons: Vec<Value> = self.targets.iter().filter(|(_, t)| t.squad_slot.is_some() && t.hp > 0.0)
            .map(|(p, t)| json!({"slot": t.squad_slot, "point": [p.0, p.1]})).collect();
        json!({"buttons": buttons, "reason": null}).as_object().unwrap().clone()
    }

    fn slot_states(&mut self) -> BTreeMap<u8, SlotState> {
        self.tick();
        let arc = self.selected().is_some_and(|t| !t.out_of_arc) && !self.tinted;
        (1..=8).map(|slot| (slot, SlotState { active: self.slots.contains_key(&slot) || self.lit.contains(&slot), in_arc: arc,
                                              reach: false })).collect()
    }
}

type StopWhen = Box<dyn FnMut(&mut Scene) -> bool + Send>;
type Adjust = Box<dyn FnOnce(&mut SpectrisFarmOptions)>;

struct Run {
    timeout: f64,
    stop_when: Option<StopWhen>,
    view: Option<RgbImage>,
    markers: Option<MarkersFn>,
    adjust: Vec<Adjust>,
}

fn run() -> Run {
    Run { timeout: 8.0, stop_when: None, view: None, markers: None, adjust: Vec::new() }
}

impl Run {
    fn timeout(mut self, seconds: f64) -> Run {
        self.timeout = seconds;
        self
    }
    fn until(mut self, stop_when: impl FnMut(&mut Scene) -> bool + Send + 'static) -> Run {
        self.stop_when = Some(Box::new(stop_when));
        self
    }
    fn view(mut self, image: RgbImage) -> Run {
        self.view = Some(image);
        self
    }
    fn set(mut self, adjust: impl FnOnce(&mut SpectrisFarmOptions) + 'static) -> Run {
        self.adjust.push(Box::new(adjust));
        self
    }
    fn no_platforms(self) -> Run {
        self.set(|o| o.platforms = false)
    }
    fn no_drones(self) -> Run {
        self.set(|o| o.drones = false)
    }
    /// blue_farm: platforms off, blue prey, drones up to 2000 HP.
    fn blue(self) -> Run {
        self.set(|o| {
            o.platforms = false;
            o.prey = "blue".into();
            o.drone_max_hp = 2000;
        })
    }
}

fn farm(directory: &Path, scene: &Shared, run: Run) -> Map<String, Value> {
    let cancel = directory.join("cancel");
    let deadline = now() + run.timeout;
    let made = scene.clone();
    let factory = Box::new(move |backend, _journal| {
        let clicked = made.clone();
        let dispatcher = KeyDispatcher::new(backend, Some(Arc::new(move |at| lock(&clicked).click(at))), Arc::default());
        let mut scene = lock(&made);
        scene.keys = Some(dispatcher.keys.clone());
        scene.buttons = Some(dispatcher.buttons.clone());
        scene.seen_keys = 0;
        Ok(dispatcher as Arc<dyn Dispatcher>)
    });
    let stop_when = Arc::new(Mutex::new(run.stop_when));
    let check = {
        let (cancel, stop_when) = (cancel.clone(), stop_when.clone());
        Arc::new(move |scene: &mut Scene| {
            let asked = stop_when.lock().unwrap().as_mut().is_some_and(|f| f(scene));
            if asked || now() > deadline {
                std::fs::write(&cancel, "stop").unwrap();
            }
        })
    };
    let chat = lock(scene).chat.is_some();
    let frame_size = match (&run.view, chat) {
        (Some(view), _) => (view.width() as i64, view.height() as i64),
        (None, true) => (3840, 2160),
        (None, false) => (2650, 1883),
    };
    let frame: Frame = {
        let (scene, check, view) = (scene.clone(), check.clone(), run.view.clone());
        Arc::new(move || {
            let mut scene = lock(&scene);
            check(&mut scene);
            Ok(if scene.chat.is_some() { scene.chat_frame() } else { view.clone().unwrap_or_else(|| RgbImage::new(2650, 1883)) })
        })
    };
    let observe: Observe = {
        let (scene, check) = (scene.clone(), check.clone());
        Arc::new(move || {
            let mut scene = lock(&scene);
            check(&mut scene); // a state that captures nothing still ends on time
            Ok(Some(Arc::new(scene.observe())))
        })
    };
    let mut options = SpectrisFarmOptions { look_interval: 0.1, poll: 0.1, settle: 0.05, stall_seconds: 1.0,
                                            rocket_slots: ROCKETS.to_vec(), gun_slots: GUNS.to_vec(), ..SpectrisFarmOptions::default() };
    let shown = scene.clone();
    options.readers.markers = run.markers.unwrap_or_else(|| Arc::new(move |_, _, colour, _| lock(&shown).markers(colour)));
    let slots = scene.clone();
    options.readers.slot_states = Arc::new(move |_, _| lock(&slots).slot_states());
    let squad = scene.clone();
    options.readers.squad = Arc::new(move |_, _| lock(&squad).squad());
    options.readers.ammo = Arc::new(|_, _, _| Some(9000));
    for adjust in run.adjust {
        adjust(&mut options);
    }
    let mut run_options = RunOptions::new(factory, observe, frame, "test", frame_size, &cancel);
    run_options.scope = "synthetic".into();
    run_spectris_farm(&directory.join("run"), options, run_options).unwrap()
}

fn shared(scene: Scene) -> Shared {
    Arc::new(Mutex::new(scene))
}

fn s(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

/// The run's journal: one decision per line.
fn decisions(directory: &Path) -> Vec<Value> {
    let journal = directory.join("run").join("spectris_farm").join("timeline.jsonl");
    std::fs::read_to_string(journal).map_or(Vec::new(), |text| text.lines().map(|l| serde_json::from_str(l).unwrap()).collect())
}

fn decided(directory: &Path) -> Vec<String> {
    decisions(directory).iter().map(|d| d["decision"].as_str().unwrap().to_string()).collect()
}

fn loop_kinds(result: &Map<String, Value>) -> Vec<String> {
    result["loop"]["decisions"].as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap().to_string()).collect()
}

fn journal(directory: &Path) -> String {
    std::fs::read_to_string(directory.join("run").join("spectris_farm").join("timeline.jsonl")).unwrap_or_default()
}

fn position(items: &[String], wanted: &str) -> usize {
    items.iter().position(|k| k == wanted).unwrap_or_else(|| panic!("{wanted} not in {items:?}"))
}

fn first_look(directory: &Path, result: &Map<String, Value>) -> Vec<Value> {
    let trace = directory.join("run").join("spectris_farm").join("trace");
    bsgo::trace::iter_trace_events(&trace, result["run_id"].as_str().unwrap()).unwrap().into_iter()
        .map(|row| row["payload"].clone()).filter(|p| p.get("look_id") == Some(&json!(1))).collect()
}

fn dir(scratch: &Scratch) -> PathBuf {
    scratch.0.clone()
}

#[test]
fn a_farm_switches_the_chat_to_combat_log_and_records_what_a_kill_paid() {
    let mut scene = Scene::new(vec![((900, 1300), t(800))]);
    scene.chat = Some(Chat { tab: "wing".into(), tab_clicks: 0 });
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let rewards = dir(&scratch).join("run").join("rewards.jsonl");
    let result = farm(&scratch.0, &scene, run().no_platforms().until(move |s| {
        s.hp((900, 1300)) <= 0.0 && std::fs::read_to_string(&rewards).is_ok_and(|text| text.contains("\"amount\""))
    }));
    let scene = lock(&scene);
    assert_eq!(scene.chat.as_ref().unwrap().tab_clicks, 1);
    assert_eq!(scene.steers, 0);
    assert_eq!(result["rewards"]["totals"], json!({"Titanium": 8826}));
}

#[test]
fn a_platform_gets_every_rocket_and_every_gun_and_no_slot_key() {
    // Live 2026-12-02 in Spectris: a platform got slot key 4 (a gun by then) and no rocket.
    let platform = (900, 1300);
    let scene = shared(Scene::new(vec![(platform, t(1250).at(2400).dps(1500.0))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_drones().until(move |s| s.hp(platform) <= 0.0));
    let scene = lock(&scene);
    assert_eq!(scene.fired(), s(&["F", "G"]));
    assert_eq!(scene.hp(platform), 0.0);
    assert_eq!(result["counts"]["platforms"], json!(1));
    assert_eq!(scene.steers, 0);
}

#[test]
fn two_platforms_are_fired_at_one_after_the_other_with_everything() {
    let (first, second) = ((900, 1300), (1700, 1400));
    let scene = shared(Scene::new(vec![(first, t(1250).at(2290).dps(3000.0)), (second, t(1250).at(2530).dps(3000.0))]));
    let scratch = Scratch::new("spectris");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let watched = seen.clone();
    let result = farm(&scratch.0, &scene, run().no_drones().until(move |s| {
        if s.selected.is_some() {
            watched.lock().unwrap().push(s.targets.values().filter(|t| 0.0 < t.hp && t.hp < t.max_hp as f64).count());
        }
        s.targets.values().all(|t| t.hp <= 0.0)
    }));
    assert_eq!(result["counts"]["platforms"], json!(2));
    assert_eq!(lock(&scene).fired(), s(&["F", "G", "F", "G"]));
    assert!(seen.lock().unwrap().iter().all(|n| *n <= 1), "never two targets burning at once");
}

#[test]
fn platforms_down_are_counted_and_a_small_drone_comes_next_not_a_strong_one() {
    let scene = shared(Scene::new(vec![((900, 1300), t(1250).dps(6000.0).at(2295)), ((1300, 1000), t(3000).at(2461)),
                                       ((1500, 1100), t(800).at(2380))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(lock(&scene).hp((1300, 1000)), 3000.0, "the strong drone is never fired at");
    let strong: Vec<&Value> = result["loop"]["decisions"].as_array().unwrap().iter().filter(|d| d["kind"] == "drone_too_strong").collect();
    assert!(!strong.is_empty() && strong[0]["max_hp"] == 3000 && strong[0]["limit"] == 1800);
    assert_eq!(result["counts"]["platforms"], json!(1));
    assert!(loop_kinds(&result).contains(&"drone_fired".to_string()));
    assert_eq!(lock(&scene).steers, 0);
}

#[test]
fn a_drone_gets_its_rocket_budget_by_max_hp_then_the_launchers_go_to_the_next_drone() {
    // The user (2026-12-14): 800-900 HP needs 15 rockets, 1500-1800 HP needs 30; then switch target.
    let mut start = Scene::new(vec![((1500, 1100), t(825).dps(30.0).at(2500)), ((1700, 900), t(1650).dps(30.0).at(2700))]);
    start.f_toggles = true;
    let scene = shared(start);
    let scratch = Scratch::new("spectris");
    // 30 rockets a second here: the 15- and 30-rocket budgets take half a second and a second.
    let result = farm(&scratch.0, &scene, run().timeout(6.0).no_platforms().set(|o| o.rockets_per_second = 30.0)
        .until(|s| s.targets.values().all(|t| t.hp < t.max_hp as f64) && s.slots.is_empty()));
    let all = decisions(&scratch.0);
    let spent: Vec<&Value> = all.iter().filter(|d| d["decision"] == "drone_budget_spent").collect();
    assert_eq!(spent.iter().map(|d| (d["max_hp"].as_i64().unwrap(), d["budget"].as_i64().unwrap())).collect::<Vec<_>>(),
               [(825, 15), (1650, 30)], "{spent:?}");
    assert!(spent.iter().all(|d| d["rockets"].as_i64().unwrap() >= d["budget"].as_i64().unwrap()));
    let fired: Vec<i64> = all.iter().filter(|d| d["decision"] == "drone_fired")
        .map(|d| d["max_hp"].as_i64().unwrap()).collect();
    assert_eq!(fired, [825, 1650], "each drone fired at once: one left to its rockets is not taken again");
    let scene = lock(&scene);
    assert!(scene.hp((1500, 1100)) > 0.0 && scene.hp((1700, 900)) > 0.0, "the run moved on before either died");
    assert_eq!(result["counts"]["budgets_spent"], json!(2));
}

#[test]
fn both_colours_are_hunted_one_at_a_time_when_the_budget_is_off() {
    // Serpentos (the user 2026-12-14): drones and blue NPCs of every size, one at a time, so a
    // dangerous sector is not aggroed by rockets left on several targets.
    let mut start = Scene::new(vec![((1500, 1100), t(5000).dps(4000.0).at(2200)), ((1300, 1000), t(825).dps(4000.0).at(2400).blue())]);
    start.f_toggles = true;
    let scene = shared(start);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().timeout(6.0).no_platforms().set(|o| {
        o.prey = "both".into();
        o.drone_max_hp = 1_000_000;
        o.drone_rockets = vec![];
    }).until(|s| s.targets.values().all(|t| t.hp <= 0.0)));
    let all = decisions(&scratch.0);
    let kinds: Vec<&str> = all.iter().filter_map(|d| d["decision"].as_str())
        .filter(|k| ["drone_fired", "drone_down", "drone_budget_spent"].contains(k)).collect();
    assert_eq!(kinds, ["drone_fired", "drone_down", "drone_fired", "drone_down"], "each target is down before the next is fired at");
    let fired: Vec<i64> = all.iter().filter(|d| d["decision"] == "drone_fired").map(|d| d["max_hp"].as_i64().unwrap()).collect();
    assert_eq!(fired.iter().copied().collect::<std::collections::BTreeSet<_>>(), [825, 5000].into(), "a yellow and a blue target");
}

#[test]
fn rockets_that_go_quiet_on_a_living_target_keep_it_and_nothing_else_is_clicked() {
    // Live 2026-12-14 in Serpentos: rockets stopped on a living drone (out of range or arc), it was
    // judged down, and the next look's clicks sent the still-toggled rockets into two strong NPCs.
    let drone = (1500, 1100);
    let strong = (1300, 1000);
    let scene = shared(Scene::new(vec![(drone, t(880).engaged().dps(100.0).at(2200)), (strong, t(3000).at(2400).blue())]));
    let quiet = scene.clone();
    std::thread::spawn(move || {
        while !lock(&quiet).slots.keys().any(|s| ROCKETS.contains(s)) {
            sleep(Duration::from_millis(20));
        }
        sleep(Duration::from_millis(300));
        let mut scene = lock(&quiet);
        for slot in ROCKETS {
            scene.slots.remove(&slot); // it drifted out of the arc: still selected, still alive
        }
    });
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().timeout(3.0).no_platforms().set(|o| {
        o.prey = "both".into();
        o.drone_max_hp = 2000;
        o.drone_rockets = vec![];
    }));
    let kinds: Vec<String> = decisions(&scratch.0).iter().filter_map(|d| d["decision"].as_str().map(str::to_string)).collect();
    assert!(kinds.contains(&"rockets_paused".to_string()), "{kinds:?}");
    assert!(!kinds.contains(&"drone_down".to_string()), "a drone the card shows alive is not down: {kinds:?}");
    let scene = lock(&scene);
    assert!(scene.hp(drone) > 0.0);
    assert_eq!(scene.hp(strong), 3000.0, "the strong NPC is never fired at");
    assert_eq!(scene.clicks.len(), 1, "only the drone was clicked: {:?}", scene.clicks);
}

#[test]
fn a_drone_given_up_after_its_rockets_stay_quiet_lets_the_run_go_on() {
    let drone = (1500, 1100);
    let mut start = Scene::new(vec![(drone, t(880).dps(100.0).at(2200))]);
    start.f_toggles = true;
    let scene = shared(start);
    let quiet = scene.clone();
    std::thread::spawn(move || {
        while !lock(&quiet).slots.keys().any(|s| ROCKETS.contains(s)) {
            sleep(Duration::from_millis(20));
        }
        sleep(Duration::from_millis(300));
        let mut scene = lock(&quiet);
        scene.targets.get_mut(&drone).unwrap().out_of_arc = true;
        for slot in ROCKETS {
            scene.slots.remove(&slot);
        }
    });
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().timeout(4.0).no_platforms().set(|o| o.silent_seconds = 1.0)
        .until(|_| false));
    let kinds: Vec<String> = decisions(&scratch.0).iter().filter_map(|d| d["decision"].as_str().map(str::to_string)).collect();
    assert!(kinds.contains(&"drone_given_up".to_string()), "{kinds:?}");
}

#[test]
fn a_target_that_takes_no_damage_is_noted_but_never_toggled_off() {
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).dps(0.0))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(2.5).no_platforms());
    let fired = lock(&scene).fired();
    assert_eq!(fired[..2], s(&["F", "G"]), "on once");
    assert_eq!(fired.iter().filter(|k| *k == "F").count(), 1, "never pressed again while it lives");
    assert_eq!(result["counts"]["stalled"], json!(1));
}

#[test]
fn a_platform_out_of_rocket_range_is_not_fired_at() {
    let (far, near) = ((1800, 1100), (1700, 1400));
    let scene = shared(Scene::new(vec![(far, t(1250).at(3409).label(2900)), (near, t(1250).at(2532))]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().timeout(1.5).no_drones().set(|o| o.rocket_range = 3000.0));
    assert_eq!(lock(&scene).hp(far), 1250.0);
    assert!(lock(&scene).hp(near) < 1250.0);
}

#[test]
fn a_platform_no_launcher_can_reach_is_passed_over_and_said_why() {
    let (behind, ahead) = ((900, 1300), (1700, 1400));
    let mut out_of_arc = t(1250).at(2300);
    out_of_arc.out_of_arc = true;
    let scene = shared(Scene::new(vec![(behind, out_of_arc), (ahead, t(1250).at(2500))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_drones().until(move |s| s.hp(ahead) < 1250.0));
    let skipped: Vec<Value> = decisions(&scratch.0).into_iter().filter(|d| d["decision"] == "platform_skipped").collect();
    assert_eq!(skipped[0]["why"], json!("platform_out_of_arc"));
    assert_eq!(lock(&scene).hp(behind), 1250.0);
    assert_eq!(result["counts"]["platforms"], json!(0));
}

#[test]
fn trace_explains_what_was_excluded_before_and_after_clicking() {
    let scene = shared(Scene::new(vec![((1700, 1100), t(1250).at(2812).label(2700)), ((1800, 1100), t(1250).at(3000)),
                                       ((900, 1300), t(1250).at(2295))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(4.0).no_drones().set(|o| o.rocket_range = 2750.0)
        .until(|s| s.keys().contains(&"G".into())));
    let look = first_look(&scratch.0, &result);
    let [scan, out_of_range, fired] = &look[..] else { panic!("{look:?}") };
    assert_eq!(scan["event"], json!("spectris_target_scan"));
    assert_eq!(scan["rocket_range"], json!(2750.0));
    assert_eq!(scan["candidate_count"], json!(2));
    let sample: Vec<&Value> = scan["excluded"]["out_of_rocket_range"]["sample"].as_array().unwrap().iter().map(|m| &m["distance"]).collect();
    assert_eq!(sample, [&json!(3000)]);
    assert_eq!(out_of_range["outcome"], json!("platform_out_of_rocket_range"));
    assert_eq!(out_of_range["clicked_marker"]["distance"], json!(2700));
    assert_eq!(out_of_range["card"]["distance"], json!(2812));
    assert_eq!(fired["outcome"], json!("fire_platform"));
    assert_eq!(lock(&scene).fired()[..2], s(&["F", "G"]));
}

#[test]
fn drones_only_leaves_live_platforms_alone() {
    let scene = shared(Scene::new(vec![((900, 1300), t(1250).at(2295)), ((1500, 1100), t(800).at(2100))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(lock(&scene).hp((900, 1300)), 1250.0);
    assert_eq!(result["counts"]["drones"], json!(1));
}

#[test]
fn every_update_carries_the_watched_targets_hp() {
    // Live, the panel's Drone box read "HP -": the step update after each poll had no HP.
    let mut farm = SpectrisFarm::new(SpectrisFarmOptions::default()).unwrap();
    farm.target = Some(Target { what: "drone".into(), max_hp: json!(825), best: Some(620), drop_at: 0.0, fired_at: 0.0,
                                budget: None, silent_since: None,
                                distance: Value::Null, stalled: false });
    bsgo::program::Program::publish(&farm, Some("target"), vec![]);
    let result = bsgo::program::Program::core(&farm).result().clone();
    assert_eq!(result["loop"]["hp"], json!(620));
    assert_eq!(result["loop"]["engaged"], json!({"target": "drone"}));
}

#[test]
fn unknown_prey_or_no_targets_is_refused() {
    let refused = |o: SpectrisFarmOptions| SpectrisFarm::new(o).err().map(|e| e.described());
    assert_eq!(refused(SpectrisFarmOptions { prey: "red".into(), ..SpectrisFarmOptions::default() }), Some("ValueError: targets".into()));
    assert_eq!(refused(SpectrisFarmOptions { platforms: false, drones: false, ..SpectrisFarmOptions::default() }),
               Some("ValueError: targets".into()));
}

#[test]
fn an_unread_card_range_falls_back_to_the_marker_label() {
    let mut target = t(800).at(2400);
    target.range_unread = true;
    let scene = shared(Scene::new(vec![((1500, 1100), target)]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(result["counts"]["drones"], json!(1));
}

#[test]
fn a_damaged_hull_starts_nothing_new_until_it_regenerates() {
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).at(2400))]).hull(3500.0));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().timeout(1.0).set(|o| o.repair_at = 5005.0)); // no repair here
    assert_eq!(lock(&scene).keys(), Vec::<String>::new());
    assert!(loop_kinds(&result).contains(&"hull_recovering".to_string()));
}

#[test]
fn a_run_started_before_the_hull_reads_waits_for_it_and_then_fights() {
    // Live 2026-11-22: started right after the game restarted, the first click was refused
    // (no hull reading until the new window's HUD factor was confirmed) and ended the run.
    let mut scene = Scene::new(vec![((1500, 1100), t(800).at(2400))]);
    scene.hull_unread_until = now() + 1.5;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().timeout(6.0).until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(lock(&scene).hp((1500, 1100)), 0.0);
    assert!(!result["reason"].to_string().contains("not_delivered"));
}

#[test]
fn guns_go_on_with_the_rockets_and_the_game_clears_them_when_it_dies() {
    // G is a toggle the game clears at the kill: an off-press then would turn them back on.
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).at(1900).dps(450.0))]));
    let scratch = Scratch::new("spectris");
    let directory = dir(&scratch);
    farm(&scratch.0, &scene, run().no_platforms().timeout(6.0).until(move |_| decided(&directory).contains(&"guns_stopped".into())));
    assert_eq!(lock(&scene).fired(), s(&["F", "G"]));
    let kinds = decided(&scratch.0);
    assert!(position(&kinds, "drone_fired") < position(&kinds, "drone_down"));
    assert!(position(&kinds, "drone_down") < position(&kinds, "guns_stopped"));
}

#[test]
fn a_stop_mid_fight_turns_the_guns_off() {
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).at(1900).dps(1.0))]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(6.0).until(|s| s.keys().contains(&"G".into())));
    let mut scene = lock(&scene);
    assert_eq!(scene.fired(), s(&["F", "G", "G"]), "G on, then off at the stop");
    scene.tick();
    assert!(!GUNS.iter().any(|slot| scene.slots.contains_key(slot)));
}

#[test]
fn guns_already_firing_are_not_toggled_off_by_the_next_target() {
    let mut scene = Scene::new(vec![((1500, 1100), t(800).engaged().at(400))]);
    scene.lit = GUNS.to_vec();
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(3.0).until(|s| s.keys().contains(&"F".into())));
    let keys = lock(&scene).keys();
    assert!(keys.contains(&"F".into()));
    assert!(!keys.contains(&"G".into()));
}

fn repair_scene(hull: f64) -> Scene {
    let mut scene = Scene::new(vec![((1500, 1100), t(800).at(1900).hidden())]).hull(hull);
    scene.repair_point = Some((2650 - 333, 1883 - 111));
    scene
}

#[test]
fn a_hull_1000_below_full_clicks_the_repair_once() {
    // Live: the instant hull repair is the ability with a use count, under the weapon slots.
    let mut scene = repair_scene(2900.0);
    scene.repair_to = Some(5005.0);
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(5.0));
    assert_eq!(lock(&scene).repairs, Some(1));
    let journal = journal(&scratch.0);
    assert!(journal.contains("repair_used"));
    assert!(!journal.contains("repair_no_effect"));
}

#[test]
fn a_repair_that_does_nothing_is_noted_and_not_repeated_at_once() {
    let scene = shared(repair_scene(2900.0));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(5.0));
    assert_eq!(lock(&scene).repairs, Some(1), "one try per minute");
    assert!(journal(&scratch.0).contains("repair_no_effect"));
}

#[test]
fn a_scratched_hull_is_not_repaired() {
    let scene = shared(repair_scene(4200.0));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(1.0));
    assert_eq!(lock(&scene).repairs, None);
}

#[test]
fn under_fire_a_damaged_hull_keeps_fighting() {
    // Live in Gemino: it rested at 3918 hull while a 580-HP Elite Viper at 430 m shot it to half.
    let mut scene = Scene::new(vec![((1500, 1100), t(800).engaged().at(430))]).hull(3900.0);
    scene.hull_loss = 150.0;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(3.0).until(|s| s.keys().contains(&"F".into())));
    assert!(lock(&scene).keys().contains(&"F".into()));
}

#[test]
fn a_selection_with_nothing_in_view_is_dropped_once_to_bring_the_camera_back() {
    let mut scene = Scene::new(vec![((1500, 1100), t(5000).at(2400).hidden())]);
    scene.selected = Some((1500, 1100));
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(1.0));
    assert_eq!(lock(&scene).fired().iter().filter(|k| *k == "C").count(), 1);
}

#[test]
fn a_nearby_player_label_does_not_interrupt_targeting() {
    let point = (1500, 1100);
    let mut scene = Scene::new(vec![(point, t(800).at(2400))]);
    scene.hud_scale = 1.2972;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let view = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/hud_scale/oct29-4k-hostile-player-449.png");
    let result = farm(&scratch.0, &scene, run().view(view).no_platforms().until(move |s| s.hp(point) <= 0.0));
    assert_eq!(result["counts"]["drones"], json!(1));
    assert_eq!(result["reason"], json!("stopped"));
}

#[test]
fn blue_prey_uses_the_same_combat_checks_for_blue_markers() {
    // Live in Gemino the prey are Colonial NPCs (Elite Vipers) under blue labels.
    let scene = shared(Scene::new(vec![((1500, 1100), t(1800).at(1940).blue()), ((900, 700), t(800).at(2000))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().blue().until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(lock(&scene).hp((1500, 1100)), 0.0);
    assert_eq!(lock(&scene).hp((900, 700)), 800.0, "yellow markers are not the prey");
    assert_eq!(result["reason"], json!("stopped"));
}

#[test]
fn blue_npcs_are_killed_one_at_a_time() {
    // The user, 2026-12-02: "always a single target with all weapons" (Gemino too).
    let scene = shared(Scene::new(vec![((1500, 1100), t(600).at(1900).blue().dps(900.0)),
                                       ((1300, 1000), t(600).at(1950).blue().dps(900.0))]));
    let scratch = Scratch::new("spectris");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let watched = seen.clone();
    let result = farm(&scratch.0, &scene, run().blue().until(move |s| {
        watched.lock().unwrap().push(s.targets.values().filter(|t| 0.0 < t.hp && t.hp < t.max_hp as f64).count());
        s.targets.values().all(|t| t.hp <= 0.0)
    }));
    assert_eq!(result["counts"]["drones"], json!(2));
    assert!(seen.lock().unwrap().iter().all(|n| *n <= 1));
}

#[test]
fn a_target_only_a_squadmate_has_selected_is_fired_at_through_their_button() {
    // Hatir (2026-11-28): the squad fights by the outpost; their targets are often off screen
    // or under another label, and their button selects the same target.
    let button = (340, 120);
    let scene = shared(Scene::new(vec![(button, t(1800).at(1934).blue().hidden().squad(1))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().blue().timeout(6.0).until(move |s| s.hp(button) <= 0.0));
    assert_eq!(lock(&scene).hp(button), 0.0);
    assert_eq!(lock(&scene).steers, 0);
    assert_eq!(result["counts"]["squad_picks"], json!(1));
}

#[test]
fn a_squadmates_target_comes_before_the_markers() {
    let (button, marker) = ((340, 120), (1500, 1100));
    let scene = shared(Scene::new(vec![(marker, t(700).at(1900).blue().dps(1.0)),
                                       (button, t(700).at(2000).blue().hidden().squad(3).dps(1.0))]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().blue().timeout(3.0).until(|s| s.keys().contains(&"F".into())));
    assert_eq!(lock(&scene).selected, Some(button));
}

#[test]
fn a_squadmates_target_out_of_rocket_range_is_clicked_once_then_left_for_a_while() {
    let button = (340, 120);
    let scene = shared(Scene::new(vec![(button, t(700).at(4100).blue().hidden().squad(2))]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().blue().timeout(1.5));
    let scene = lock(&scene);
    assert_eq!(scene.clicks, [button]);
    assert!(!scene.keys().contains(&"F".into()));
}

#[test]
fn a_drone_is_fired_at_when_the_red_damage_tint_hides_every_arc() {
    // Live in Gemino: under the red tint every slot read out of arc, nothing was fired, and an
    // Expert Raptor shot the ship from 7147 to 0. F locks all rockets; those in arc fire.
    let mut scene = Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]);
    scene.tinted = true;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().blue().timeout(3.0).until(|s| s.keys().contains(&"F".into())));
    assert!(lock(&scene).keys().contains(&"F".into()));
}

/// Start stocked. Only after F can the test launcher run low, so the initial per-slot
/// check (including guns) cannot mask a regression in the checks during combat.
fn after_f(scene: &Shared, read: impl Fn(&[u8]) -> i64 + Send + Sync + 'static) -> bsgo::spectris_farm::AmmoFn {
    let scene = scene.clone();
    Arc::new(move |_, _, slots| {
        Some(if ROCKETS.contains(&slots[0]) && lock(&scene).keys().contains(&"F".into()) {
            read(slots)
        } else { 9000 })
    })
}

#[test]
fn an_empty_rocket_pool_ends_the_run_when_restock_is_off() {
    // F that fires nothing gets the pool read; an empty one ends the run instead of inviting fire.
    let mut start = Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]);
    start.dry = ROCKETS.to_vec();
    let scene = shared(start);
    let scratch = Scratch::new("spectris");
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let ammo = after_f(&scene, move |_| { counter.fetch_add(1, Ordering::SeqCst); 0 });
    let result = farm(&scratch.0, &scene, run().blue().timeout(3.0).set(move |o| {
        o.readers.ammo = ammo;
        o.restock_enabled = Arc::new(|| false);
    }));
    assert_eq!(result["reason"], json!("out_of_ammo"));
    assert_eq!(reads.load(Ordering::SeqCst), ROCKETS.len(), "one check per launcher after F fired nothing");
}

#[test]
fn the_rocket_pool_is_not_read_while_f_fires() {
    // The user (2026-12-14): "we should NOT be checking the count of ammo before every single shot".
    let scene = shared(Scene::new(vec![((1500, 1100), t(719).dps(6000.0).at(2100).blue()),
                                       ((1300, 1000), t(719).dps(6000.0).at(2200).blue())]));
    let scratch = Scratch::new("spectris");
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let ammo = after_f(&scene, move |_| { counter.fetch_add(1, Ordering::SeqCst); 250 });
    farm(&scratch.0, &scene, run().blue().timeout(4.0).set(move |o| {
        o.readers.ammo = ammo;
    }).until(|s| s.targets.values().all(|t| t.hp <= 0.0)));
    assert!(lock(&scene).targets.values().all(|t| t.hp <= 0.0), "both were shot");
    assert_eq!(reads.load(Ordering::SeqCst), 0, "a low pool is never read while the rockets fire");
}

#[test]
fn a_low_rocket_pool_starts_the_restock_with_a_right_click_on_a_rocket_slot() {
    let mut start = Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]);
    start.dry = ROCKETS.to_vec();
    let scene = shared(start);
    let scratch = Scratch::new("spectris");
    let ammo = after_f(&scene, |_| 250);
    farm(&scratch.0, &scene, run().blue().timeout(3.0).set(move |o| o.readers.ammo = ammo)
        .until(|s| s.buttons.as_ref().is_some_and(|b| b.lock().unwrap().iter().any(|b| b.1 == "right"))));
    let buttons: Vec<String> = lock(&scene).buttons.as_ref().unwrap().lock().unwrap().iter().map(|b| b.1.clone()).collect();
    assert_eq!(buttons, ["left", "right"], "the target is clicked, F fires nothing, then a rocket slot is right-clicked");
    assert!(journal(&scratch.0).contains("restock_no_panel"), "a blank test frame shows no panel: nothing more is clicked");
}

#[test]
fn a_pool_that_ran_dry_beside_another_launchers_own_ammo_is_restocked() {
    // Live 2026-12-23 in the Fenrir: slots 1 and 3 fire Heavy Warheads, slot 2 another missile with
    // its own pool. The warheads ran out at 06:46; slot 2 still lit on every F, so the farm judged
    // the rockets firing, never read the pool, and fired for 48 minutes with no kill.
    let mut start = Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]);
    start.dry = vec![1, 3];
    let scene = shared(start);
    let scratch = Scratch::new("spectris");
    let read = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let reads = read.clone();
    let ammo = after_f(&scene, move |slots| { reads.lock().unwrap().push(slots.to_vec()); 0 });
    farm(&scratch.0, &scene, run().blue().timeout(3.0).set(move |o| {
        o.readers.ammo = ammo;
    }).until(|s| s.buttons.as_ref().is_some_and(|b| b.lock().unwrap().iter().any(|b| b.1 == "right"))));
    assert_eq!(read.lock().unwrap()[..3], [vec![1], vec![2], vec![3]], "every launcher's plate is read on its own");
    let buttons: Vec<String> = lock(&scene).buttons.as_ref().unwrap().lock().unwrap().iter().map(|b| b.1.clone()).collect();
    assert_eq!(buttons, ["left", "right"], "the target is clicked, F lights only slot 2, then a dry slot is right-clicked");
}

#[test]
fn an_empty_launcher_that_stays_lit_is_restocked_at_the_timed_read() {
    // Live 2026-12-24 in Gemino: slots 2-7 read 0 under their white outline while slot 1's own
    // missile stayed dark and unread; the farm fired nothing for 10 minutes.
    let scene = shared(Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]));
    let scratch = Scratch::new("spectris");
    let ammo = after_f(&scene, |slots| if slots == [2] { 0 } else { 1443 });
    farm(&scratch.0, &scene, run().blue().timeout(3.0).set(move |o| {
        o.pool_check_seconds = 0.0;
        o.readers.ammo = ammo;
    }).until(|s| s.buttons.as_ref().is_some_and(|b| b.lock().unwrap().iter().any(|b| b.1 == "right"))));
    let buttons: Vec<String> = lock(&scene).buttons.as_ref().unwrap().lock().unwrap().iter().map(|b| b.1.clone()).collect();
    assert_eq!(buttons, ["left", "right"], "F lights every slot, yet the empty one is read and right-clicked");
    assert!(journal(&scratch.0).contains("\"slot\": 2"), "the lowest plate, slot 2's, is the pool that counts");
}

#[test]
fn f_that_turned_the_rockets_off_is_pressed_again_for_the_next_target() {
    let (first, second) = ((1500, 1100), (1300, 1000));
    let mut scene = Scene::new(vec![(first, t(600).at(1900).blue().dps(60.0).hidden()), (second, t(600).at(1950).blue().dps(60.0))]);
    scene.f_toggles = true;
    for slot in ROCKETS {
        scene.slots.insert(slot, first); // rockets firing at the last target
    }
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().blue().timeout(4.0)
        .until(move |s| s.keys().contains(&"G".into()) && ROCKETS.iter().all(|slot| s.slots.get(slot) == Some(&second))));
    let mut scene = lock(&scene);
    assert_eq!(scene.fired()[..2], s(&["F", "F"]), "F turned them off, F again locks them on the next");
    scene.tick();
    assert!(ROCKETS.iter().all(|slot| scene.slots.get(slot) == Some(&second)));
    assert!(decided(&scratch.0).contains(&"f_toggled_off".into()));
}

#[test]
fn a_drone_over_the_limit_is_clicked_once_then_passed_over_while_remembered() {
    // Live: eleven clicks on 1650-HP drones in a row cost two minutes between kills.
    let scratch = Scratch::new("spectris");
    let scene = shared(Scene::new(vec![((1300, 1000), t(2400).at(2461))]));
    let result = farm(&scratch.0, &scene, run().no_platforms().timeout(1.5));
    assert_eq!(result["counts"]["clicks"], json!(1));
    let scene = shared(Scene::new(vec![((1300, 1000), t(2400).at(2461))]));
    // Until the second click (a loaded machine is slow to make it), at most 4 s.
    let result = farm(&scratch.0.join("again"), &scene, run().no_platforms().timeout(4.0).set(|o| o.pass_seconds = 0.2)
        .until(|s| s.clicks.len() > 1));
    assert!(result["counts"]["clicks"].as_i64().unwrap() > 1, "clicked again once the memory runs out");
}

#[test]
fn a_small_drone_near_a_remembered_strong_one_is_still_clicked() {
    // Live: an 80 m memory band hid small drones bunched at the same range; gaps grew to 99 s.
    let scene = shared(Scene::new(vec![((1300, 1000), t(2400).at(2461)), ((1500, 1100), t(800).at(2495))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(result["counts"]["drones"], json!(1));
}

#[test]
fn with_platforms_off_a_platform_is_clicked_once_per_run() {
    // Live: with Platforms off the two platforms were clicked again every 30 s.
    let scene = shared(Scene::new(vec![((900, 1300), t(1250).at(2511))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().timeout(1.5).set(|o| o.pass_seconds = 0.1));
    assert_eq!(result["counts"]["clicks"], json!(1));
}

#[test]
fn a_small_drone_passed_over_says_why() {
    // Live: a drone at 2549 m in the right arc was neither fired at nor explained.
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).at(2400))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_drones().timeout(1.0));
    assert_eq!(result["loop"]["inspected"][0]["skipped"], json!("drones_off"));
    assert_eq!(lock(&scene).hp((1500, 1100)), 800.0);
}

#[test]
fn nothing_beyond_rocket_range_is_clicked() {
    let scene = shared(Scene::new(vec![((1500, 1100), t(800).at(3600))]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().timeout(1.0).set(|o| o.rocket_range = 3000.0));
    assert!(!lock(&scene).keys().contains(&"click".into()));
}

#[test]
fn platforms_take_priority_even_when_a_drone_is_the_first_marker() {
    let (drone, platform) = ((1500, 1100), (900, 1300));
    let scene = shared(Scene::new(vec![(drone, t(800).at(2100)), (platform, t(1250).at(2295).dps(6000.0))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().set(|o| o.clicks_per_look = 1).until(move |s| s.hp(drone) <= 0.0));
    let kinds = loop_kinds(&result);
    assert!(position(&kinds, "platform_fired") < position(&kinds, "platform_down"));
    assert!(position(&kinds, "platform_down") < position(&kinds, "drone_fired"));
}

#[test]
fn a_platform_that_appears_later_comes_before_a_waiting_drone() {
    let (first, next_platform, drone) = ((900, 1300), (1150, 1450), (1500, 1100));
    let scene = shared(Scene::new(vec![(first, t(1250).at(2156).dps(6000.0)), (drone, t(800).at(2050)),
                                       (next_platform, t(1250).at(2471).dps(6000.0).hidden())]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().until(move |s| {
        let hidden = s.hp(first) > 0.0;
        s.targets.get_mut(&next_platform).unwrap().hidden = hidden;
        s.hp(drone) <= 0.0
    }));
    let fired: Vec<(Value, Value)> = decisions(&scratch.0).iter()
        .filter(|d| d["decision"].as_str().unwrap().ends_with("_fired")).map(|d| (d["decision"].clone(), d["distance"].clone())).collect();
    assert_eq!(fired, [(json!("platform_fired"), json!(2156)), (json!("platform_fired"), json!(2471)), (json!("drone_fired"), json!(2050))]);
}

#[test]
fn a_deferred_drone_can_be_reselected_after_the_platform_search() {
    let (drone, strong) = ((1500, 1100), (1200, 1400));
    let scene = shared(Scene::new(vec![(drone, t(800).at(2100)), (strong, t(2400).at(2400))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().until(move |s| s.hp(drone) <= 0.0));
    let outcomes: Vec<Value> = first_look(&scratch.0, &result).into_iter().filter(|p| p["event"] == "spectris_target_probe")
        .map(|p| p["outcome"].clone()).collect();
    assert_eq!(outcomes, [json!("drone_deferred_for_platforms"), json!("drone_too_strong"), json!("fire_drone")]);
    assert_eq!(result["counts"]["drones"], json!(1));
}

#[test]
fn no_drone_is_fired_at_while_a_platform_burns() {
    let scene = shared(Scene::new(vec![((900, 1300), t(1250).at(2295).dps(30.0)), ((1500, 1100), t(800).at(2100))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(1.5));
    assert_eq!(lock(&scene).hp((1500, 1100)), 800.0, "the platform still burning: no drone");
    assert!(!loop_kinds(&result).contains(&"drone_fired".into()));
}

#[test]
fn a_big_platform_comes_first_then_the_drone() {
    // Bonamist (user, 2026-11-24): select, everything on it, destroyed, next; platform first.
    let (platform, drone) = ((900, 1300), (1500, 1100));
    let scene = shared(Scene::new(vec![(drone, t(880).at(2400)), (platform, t(4250).at(2798).dps(6000.0))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().set(|o| {
        o.platform_hp = 4250;
        o.drone_max_hp = 2000;
        o.rocket_range = 3000.0;
    }).until(move |s| s.hp(drone) <= 0.0));
    let kinds: Vec<String> = loop_kinds(&result).into_iter().filter(|k| k.ends_with("_fired") || k.ends_with("_down")).collect();
    assert_eq!(kinds, s(&["platform_fired", "platform_down", "drone_fired", "drone_down"]));
    assert_eq!((&result["counts"]["platforms"], &result["counts"]["drones"]), (&json!(1), &json!(1)));
    assert_eq!(lock(&scene).fired(), s(&["F", "G", "F", "G"]));
}

/// test_sector.label: `words` drawn from the learnt glyphs at the top bar's place (4K px).
fn label(words: &[&str]) -> RgbImage {
    let (gap, space) = (5u32, 12u32);
    let glyphs: Value = serde_json::from_str(&std::fs::read_to_string(bsgo::sector::font_path()).unwrap()).unwrap();
    let mut frame = RgbImage::from_pixel(3840, 2160, Rgb([8, 8, 8]));
    let mut x = 27u32;
    for (w, word) in words.iter().enumerate() {
        if w > 0 {
            x += space - gap;
        }
        for char in word.chars() {
            let rows = bsgo::np::Mask::from_json_rows(&glyphs["glyphs"][char.to_string()][0]);
            let top = 26 + (16 - rows.height as u32);
            for y in 0..rows.height {
                for dx in 0..rows.width {
                    if rows.get(y, dx) {
                        frame.put_pixel(x + dx as u32, top + y as u32, Rgb([255, 255, 255]));
                    }
                }
            }
            x += rows.width as u32 + gap;
        }
    }
    for y in 28..42 {
        for dx in 20..400 {
            frame.put_pixel(x + dx, y, Rgb([200, 40, 50]));
        }
        for dx in 500..520 {
            frame.put_pixel(x + dx, y, Rgb([255, 255, 255]));
        }
    }
    frame
}

#[test]
fn a_farm_run_goes_into_the_stats_with_its_sector() {
    // The Bonamist, Spectris and Gemino farms are all spectris_farm runs: the sector tells them apart.
    let platform = (900, 1300);
    let scene = shared(Scene::new(vec![(platform, t(4250).at(2798).dps(6000.0))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().view(label(&["51", "BONAMIST"])).set(|o| {
        o.platform_hp = 4250;
        o.rocket_range = 3000.0;
    }).until(move |s| s.hp(platform) <= 0.0));
    assert_eq!(result["sector"], json!("51 BONAMIST"));
    let db = scratch.0.join("stats.sqlite");
    bsgo::stats::ingest(&scratch.0, &db).unwrap();
    let runs = bsgo::stats::farm(&db, 7, 10).unwrap()["runs"].clone();
    let rows: Vec<(Value, Value)> = runs.as_array().unwrap().iter().map(|r| (r["sector"].clone(), r["platforms"].clone())).collect();
    assert_eq!(rows, [(json!("51 BONAMIST"), json!(1))]);
}

#[test]
fn a_marker_gone_from_the_fresh_image_is_not_clicked() {
    let scene = shared(Scene::new(vec![((900, 1300), t(1250))]));
    let scratch = Scratch::new("spectris");
    let calls = Arc::new(Mutex::new(0));
    let shown = scene.clone();
    // Seen in the first look; gone by the image taken just before the click.
    let markers: MarkersFn = Arc::new(move |_, _, colour, _| {
        let mut calls = calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 { lock(&shown).markers(colour) } else { Vec::new() }
    });
    let mut options = run().timeout(1.0);
    options.markers = Some(markers);
    let result = farm(&scratch.0, &scene, options);
    assert!(!lock(&scene).keys().contains(&"click".into()));
    assert_eq!(lock(&scene).steers, 0);
    assert_eq!(result["reason"], json!("stopped"));
    assert_eq!(result["stopped_by"], json!("stop"), "the stop request's own words");
}

#[test]
fn a_hull_below_half_with_nothing_hitting_it_starts_nothing_and_waits() {
    let scene = shared(Scene::new(vec![((900, 1300), t(1250))]).hull(2000.0));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(1.0).set(|o| o.repair_at = 5005.0)); // no repair here
    assert_eq!(lock(&scene).keys(), Vec::<String>::new());
    assert!(loop_kinds(&result).contains(&"hull_recovering".into()));
    assert_eq!(result["reason"], json!("stopped"));
}

#[test]
fn a_hull_below_half_under_fire_keeps_fighting() {
    // Live 2026-11-22: a drone at 23 m shot the hull under half; the half-hull gate refused
    // every input, the run ended, and the drone went on shooting. Stopping is certain death.
    let mut scene = Scene::new(vec![((1500, 1100), t(800).engaged().at(430))]).hull(2400.0);
    scene.hull_loss = 150.0;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(5.0).until(|s| s.hp((1500, 1100)) <= 0.0));
    assert_eq!(lock(&scene).hp((1500, 1100)), 0.0);
}

/// The game's CONNECTION LOST screen, drawn: black, a block of white text lines and a Close
/// button around the centre (live 2026-11-24, 1920 x 1080).
fn connection_lost_screen() -> RgbImage {
    let (w, h) = (2650i64, 1883i64);
    let mut screen = RgbImage::new(w as u32, h as u32);
    let (x, y) = (w / 2, h / 2);
    // PIL's rectangle includes both corners.
    let mut fill = |l: i64, t: i64, r: i64, b: i64, colour: [u8; 3]| {
        for py in t..=b {
            for px in l..=r {
                screen.put_pixel(px as u32, py as u32, Rgb(colour));
            }
        }
    };
    fill(x - 150, y - 160, x + 150, y - 130, [235, 235, 235]); // CONNECTION LOST
    for row in 0..3 {
        fill(x - 380, y - 100 + 30 * row, x + 340, y - 92 + 30 * row, [220, 220, 220]);
    }
    fill(x - 110, y + 150, x + 110, y + 185, [25, 25, 25]); // the Close button
    fill(x - 20, y + 162, x + 20, y + 172, [220, 220, 220]);
    screen
}

#[test]
fn a_game_that_lost_its_server_ends_the_farm_as_game_disconnected() {
    // Live 2026-11-24 03:00: CONNECTION LOST, and the farm waited 15 minutes with no HUD.
    let mut scene = Scene::new(vec![]);
    scene.hull_gone_at = now() + 0.3;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().view(connection_lost_screen()).timeout(6.0).set(|o| o.hud_lost_seconds = 1.0));
    let reason = result["reason"].as_str().unwrap();
    assert!(reason.starts_with("game_disconnected: own-ship hull unread for"), "{reason}");
    assert!(loop_kinds(&result).contains(&"game_lost".into()));
}

#[test]
fn a_hud_gone_for_good_on_another_screen_ends_the_farm_as_hud_lost() {
    let mut scene = Scene::new(vec![]);
    scene.hull_gone_at = now() + 0.3;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(6.0).set(|o| o.hud_lost_seconds = 1.0));
    let reason = result["reason"].as_str().unwrap();
    assert!(reason.starts_with("hud_lost: "), "{reason}");
}

#[test]
fn a_farm_started_on_the_connection_lost_screen_ends_rather_than_waits() {
    // No hull read at all: the watch's clock starts at the run's first look.
    let mut scene = Scene::new(vec![]);
    scene.hull_gone_at = now();
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().view(connection_lost_screen()).timeout(6.0).set(|o| o.hud_lost_seconds = 1.0));
    let reason = result["reason"].as_str().unwrap();
    assert!(reason.starts_with("game_disconnected: "), "{reason}");
}

#[test]
fn a_hud_hidden_for_a_moment_does_not_end_the_farm() {
    // Fog or an explosion hides the hull for seconds; only a minute without it ends a run.
    let mut scene = Scene::new(vec![]);
    scene.hull_gone_at = now() + 0.3;
    scene.back_after_a_moment = true;
    let scene = shared(scene);
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().timeout(3.0).set(|o| o.hud_lost_seconds = 1.5));
    assert_eq!(result["reason"], json!("stopped"));
}

#[test]
fn a_damaged_drone_gets_the_rockets_before_a_nearer_undamaged_one() {
    // The user (2026-12-25): an NPC turns on the ship only once damaged, so a damaged one is coming.
    let (fresh, damaged) = ((1500, 1100), (1200, 1400));
    let mut hurt = t(800).at(2600);
    hurt.hp = 300.0;
    let scene = shared(Scene::new(vec![(fresh, t(800).at(1800)), (damaged, hurt)]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().no_platforms().until(move |s| s.hp(damaged) <= 0.0));
    let fired: Vec<Value> = result["loop"]["decisions"].as_array().unwrap().iter()
        .filter(|d| d["kind"] == "drone_fired").map(|d| d["distance"].clone()).collect();
    assert_eq!(fired.first(), Some(&json!(2600)), "the damaged drone first: {fired:?}");
}

#[test]
fn an_undamaged_drone_inside_1500_m_is_left_alone() {
    let (near, hurt_near) = ((1500, 1100), (1200, 1400));
    let mut hurt = t(800).at(1200);
    hurt.hp = 300.0;
    let scene = shared(Scene::new(vec![(near, t(800).at(1400)), (hurt_near, hurt)]));
    let scratch = Scratch::new("spectris");
    farm(&scratch.0, &scene, run().no_platforms().timeout(3.0));
    let fired: Vec<Value> = decisions(&scratch.0).iter()
        .filter(|d| d["decision"] == "drone_fired").map(|d| d["distance"].clone()).collect();
    assert!(!fired.contains(&json!(1400)), "the undamaged drone at 1400 m was fired at: {fired:?}");
    assert!(fired.contains(&json!(1200)), "a damaged drone that near is still fired at: {fired:?}");
}

#[test]
fn exrun_checks_the_six_rocket_plates_and_ignores_a_squads_blue_target() {
    let drone = (1500, 1100);
    let other = (1300, 1000);
    let scene = shared(Scene::new(vec![(drone, t(825).at(2800)), (other, t(825).at(1900).blue().squad(1))]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().set(|o| {
        o.exrun_drones = true;
        o.readers.ammo = Arc::new(|_, _, slots| (2..=7).contains(&slots[0]).then_some(8523));
    }).until(move |s| s.hp(drone) <= 0.0));
    assert_eq!(result["loop"]["limits"]["rocket_slots"], json!([2,3,4,5,6,7]));
    assert_eq!(result["loop"]["limits"]["gun_slots"], json!([1,8]));
    assert!(decided(&scratch.0).contains(&"farm_gear_on".into()));
    assert_eq!(lock(&scene).hp(drone), 0.0);
    assert_eq!(lock(&scene).hp(other), 825.0);
}

#[test]
fn exrun_stops_before_engaging_in_a_group_of_colonials() {
    let scene = shared(Scene::new(vec![((1500,1100), t(825).at(2800)), ((1100,1000), t(5005).at(2350).blue()),
                                       ((1200,1200), t(5005).at(1800).blue())]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().set(|o| o.exrun_drones = true));
    assert_eq!(result["reason"], json!("colonials_nearby"));
    assert!(lock(&scene).clicks.is_empty());
    assert!(!lock(&scene).keys().contains(&"F".to_string()));
}

#[test]
fn the_pvp_set_on_the_farm_set_slots_ends_the_run_before_any_rocket() {
    // Live 2026-12-24: the Fenrir farmed Gemino in its PvP set, launchers 1-3 (1280) and guns 4-8 (4936).
    let scene = shared(Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().blue().timeout(3.0).set(|o| {
        o.farm_set_slots = vec![2, 3, 4, 5, 6, 7];
        o.readers.ammo = Arc::new(|_, _, slots| Some(if slots[0] <= 3 { 1280 } else { 4936 }));
    }));
    assert_eq!(result["reason"], json!("farm_gear_missing"));
    assert!(!lock(&scene).keys().contains(&"F".into()), "no rocket fired in the wrong gear");
}

#[test]
fn the_farm_set_on_reads_one_pool_and_the_farm_goes_on() {
    let scene = shared(Scene::new(vec![((1500, 1100), t(719).at(2100).blue())]));
    let scratch = Scratch::new("spectris");
    let result = farm(&scratch.0, &scene, run().blue().timeout(3.0).set(|o| {
        o.farm_set_slots = vec![2, 3, 4, 5, 6, 7];
        o.readers.ammo = Arc::new(|_, _, slots| Some(if slots[0] == 1 || slots[0] == 8 { 1230 } else { 1365 }));
    }));
    assert_ne!(result["reason"], json!("farm_gear_missing"));
    assert!(journal(&scratch.0).contains("farm_gear_on"));
}
