//! Spectris farm: one NPC at a time with every weapon, from a parked ship (`spectris_farm.py`).
//!
//! The user (2026-12-02): "It should be all and always a single target with all weapons". Live in
//! Spectris the farm had fired at a platform with one slot key (an old per-side launcher mode wired
//! to slots 4 and 5, which by then held guns): a single gun on it, no rocket. So there is one way to
//! fire: select the target, F (every rocket) and G (every gun) at it, watch it until the rockets
//! stop (it died), then the next one.
//!
//! States:
//! - look: click yellow markers within rocket range (squadmates' targets first), each re-found in a
//!   fresh image just before the click (a click on empty space turns the ship), and read the target
//!   card. Platforms come first: with Platforms and Drones chosen, small drones are only kept aside
//!   while the markers are scouted for a platform. A drone over `drone_max_hp` (1800 by default, the
//!   user 2026-12-14) is passed over.
//! - target: F and G are on it; its HP is watched on the card until it is gone from the card (or
//!   reads 0). Rockets that stop on a target the card still shows alive (out of range or arc) do not
//!   end it: nothing else is clicked, since toggled rockets fire at whatever is selected (live
//!   2026-12-14 in Serpentos, a drone judged down while alive sent the next clicks' rockets into two
//!   strong NPCs). After `silent_seconds` of quiet the target is given up. HP not
//!   dropping for `stall_seconds` is noted once; it stays watched (every weapon is on it). One still at
//!   full HP after `UNHIT_SECONDS` of lit launchers is out of their reach: F off, passed over.
//!   A drone gets a rocket budget by its maximum HP (`drone_rockets`): the user (2026-12-14), "if
//!   the drone has 800-900 hp then we need max 15 rockets (3 salvos), then we can switch target; if
//!   the drone has 1500-1800 then we need 30 rockets (6 salvos)". Rockets fired are counted from the
//!   time F has been on at `rockets_per_second` (the plates' ammo reads nothing at 2560 px, live
//!   2026-12-14); once the budget is spent F goes off, the rockets in flight finish it, and it
//!   is left alone for `pass_seconds` (same maximum HP within `finishing_metres`). Platforms keep
//!   every rocket until they are down.
//! - Aggro (the user 2026-12-25): an NPC turns on the ship only once it is damaged. A damaged drone
//!   is coming at the ship and gets the rockets first; undamaged ones are kept aside until the
//!   markers have been looked at, then the nearest is fired at, and one nearer than
//!   `undamaged_min_range` (1.5 km) is left alone. See docs/design/npc-farm.md.
//! - waiting: nothing to shoot: look again after `look_interval`.
//!
//! F and G are toggles. Live in Gemino (2026-11-13), F with rockets firing turned them all off: an F
//! that left no rocket firing goes again. The game clears G when its target dies; G is pressed off
//! only while the guns still fire (a stop, the hull guard).
//!
//! Squad (Hatir, 2026-11-28): beside squadmates, each look also reads their "select their target"
//! buttons (squad_targets). Their targets come first; one that could not be used is passed over
//! for `pass_seconds`, and so is one no launcher lights on (a friend). Out of a squad there are no buttons and nothing changes.
//!
//! Prey "blue" selects blue markers (live in Gemino: Elite Vipers among the asteroids), with the
//! same checks.
//!
//! Hull: below `hull_rest` nothing new starts unless something is hitting the ship (live in Gemino
//! it rested while a 580-HP Elite Viper shot it to half). Repair: the shared auto-repair, when on.
//! Ammo: read at the first looks until it reads (a low pool is topped up before the first target), then only
//! when F leaves a rocket slot dark (the user 2026-12-14: "we should NOT be checking
//! the count of ammo before every single shot"), or `pool_check_seconds` after the last read. Then
//! every rocket slot's plate is read on its own; the lowest reading below `restock_below` has the
//! shared ammo restock buy a batch for that slot, when on, and a pool that reads 0 with no launcher
//! lit ends the run. Launchers can have pools of their own, and one still lit hid an empty one for
//! 48 minutes (live 2026-12-23); an empty launcher can also stay lit (live 2026-12-24).
//!
//! Deviations: the readers Python's tests patched (hostile_markers, slot_states,
//! read_squad_targets, rocket_ammo) are fields of `Readers`, the real ones by default; markers are
//! their plain JSON. `hud_lost_seconds` sets the ship's HudWatch where tests patched
//! ship.HUD_LOST_SECONDS. A capture that fails inside the repair or restock check ends the run
//! with its error once that check returns (Python raised at once).

use crate::ammo_restock::AmmoRestock;
use crate::auto_repair::AutoRepair;
use crate::exception::Exception;
use crate::program::{Core, Program, RunOptions, run_program};
use crate::ship::Ship;
use crate::spectris_vision::Colour;
use crate::state::Snapshot;
use crate::weapon_slots::SlotState;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

pub const PLATFORM_HP: i64 = 1250;
/// Seconds of lit launchers with the target still at full HP: out of their reach (rockets fly about
/// 85 m/s, so 3 km takes 35 s).
const UNHIT_SECONDS: f64 = 60.0;

pub type MarkersFn = Arc<dyn Fn(&RgbImage, f64, Colour, Option<&mut Map<String, Value>>) -> Vec<Value> + Send + Sync>;
pub type SquadFn = Arc<dyn Fn(&RgbImage, Option<f64>) -> Map<String, Value> + Send + Sync>;
pub type AmmoFn = Arc<dyn Fn(&RgbImage, f64, &[u8]) -> Option<i64> + Send + Sync>;
pub type Switch = Arc<dyn Fn() -> bool + Send + Sync>;

/// The image readers the farm calls.
#[derive(Clone)]
pub struct Readers {
    pub markers: MarkersFn,
    pub slot_states: crate::npc_fight::SlotStatesFn,
    pub squad: SquadFn,
    pub ammo: AmmoFn,
}

impl Default for Readers {
    fn default() -> Self {
        Readers {
            markers: Arc::new(|image, scale, colour, diagnostics| {
                crate::spectris_vision::hostile_markers(image, scale, None, colour, diagnostics).iter().map(|m| m.plain()).collect()
            }),
            slot_states: Arc::new(crate::weapon_slots::slot_states),
            squad: Arc::new(crate::squad_targets::read_squad_targets),
            ammo: Arc::new(crate::ammo_plates::rocket_ammo),
        }
    }
}

/// `SpectrisFarm(...)`'s keyword arguments, with Python's defaults.
pub struct SpectrisFarmOptions {
    /// Fenrir in the centre of Exrun, with two guns and six Hounders.
    pub exrun_drones: bool,
    pub platform_hp: i64,
    pub drone_max_hp: i64,
    /// Rockets per drone: the first `(up_to_max_hp, rockets)` whose bound its maximum HP is within.
    pub drone_rockets: Vec<(i64, i64)>,
    /// How fast the launchers fire together (live 2026-12-14 in Spectris: ~155 rockets in ~190 s).
    pub rockets_per_second: f64,
    /// An undamaged drone nearer than this is left alone: hit, it would reach the ship (the user 2026-12-25).
    pub undamaged_min_range: f64,
    /// Slots the activity's farm set fills with one ammo type (the Fenrir's warheads in 2-7): their
    /// plates must read the same before anything is fired at, or the run ends `farm_gear_missing`.
    pub farm_set_slots: Vec<u8>,
    /// How long rockets may stay quiet on a target the card shows alive before it is given up.
    pub silent_seconds: f64,
    /// How far a drone left to its rockets may drift and still be known as that drone.
    pub finishing_metres: f64,
    pub platforms: bool,
    pub drones: bool,
    pub clicks_per_look: usize,
    pub look_interval: f64,
    pub poll: f64,
    pub stall_seconds: f64,
    pub settle: f64,
    pub follow: f64,
    pub rocket_range: f64,
    pub hull_rest: f64,
    pub misclick: i64,
    pub pass_seconds: f64,
    pub pass_metres: f64,
    /// "yellow", "blue" or "both".
    pub prey: String,
    pub hit: f64,
    pub hit_window: f64,
    pub repair_at: f64,
    pub repair_wait: f64,
    pub repair_enabled: Switch,
    pub rocket_slots: Vec<u8>,
    pub gun_slots: Vec<u8>,
    pub restock_enabled: Switch,
    pub restock_below: i64,
    /// Seconds between plate reads while every rocket slot lights: a lit launcher can be empty.
    pub pool_check_seconds: f64,
    pub restock_batch: i64,
    pub readers: Readers,
    pub hud_lost_seconds: f64,
}

impl Default for SpectrisFarmOptions {
    fn default() -> Self {
        SpectrisFarmOptions {
            exrun_drones: false,
            platform_hp: PLATFORM_HP, drone_max_hp: 1800, drone_rockets: vec![(1000, 15), (1800, 30)],
            rockets_per_second: 0.8, undamaged_min_range: 1500.0, farm_set_slots: Vec::new(), silent_seconds: 60.0, finishing_metres: 400.0, platforms: true, drones: true, clicks_per_look: 8, look_interval: 5.0,
            poll: 2.0, stall_seconds: 120.0, settle: 0.4, follow: 40.0, rocket_range: crate::loadout::FARM_RANGE, hull_rest: 0.8,
            misclick: 200, pass_seconds: 30.0, pass_metres: 20.0, prey: "yellow".into(), hit: 20.0, hit_window: 8.0,
            repair_at: 1000.0, repair_wait: 60.0, repair_enabled: Arc::new(|| true), rocket_slots: (1..=8).collect(),
            gun_slots: Vec::new(), restock_enabled: Arc::new(|| true), restock_below: 300, restock_batch: 2000, pool_check_seconds: 120.0,
            readers: Readers::default(), hud_lost_seconds: crate::ship::HUD_LOST_SECONDS,
        }
    }
}

/// The watched target.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub what: String,
    pub max_hp: Value,
    pub best: Option<i64>,
    pub drop_at: f64,
    pub fired_at: f64,
    pub distance: Value,
    pub stalled: bool,
    /// The rockets this target gets (None: until it is down), counted from `fired_at`.
    pub budget: Option<i64>,
    /// When its rockets went quiet while the card still showed it alive.
    pub silent_since: Option<f64>,
}

pub struct SpectrisFarm {
    core: Core,
    pub o: SpectrisFarmOptions,
    /// The marker colours hunted: yellow, blue, or both (Serpentos, the user 2026-12-14).
    colours: Vec<Colour>,
    hulls: VecDeque<(f64, f64)>,
    guns: bool,
    auto_repair: AutoRepair,
    restock: AmmoRestock,
    ammo: Option<i64>,
    slots: BTreeMap<u8, SlotState>,
    look_id: i64,
    inspected: VecDeque<Map<String, Value>>,
    passed: Vec<(f64, f64)>,
    /// Drones whose rocket budget is spent: (range, maximum HP, left alone until).
    finishing: Vec<(f64, Value, f64)>,
    squad_passed: BTreeMap<i64, f64>,
    reset_view: bool,
    pub target: Option<Target>,
    counts: Map<String, Value>,
    marker_ids: u64,
    /// When the plates were last read.
    pool_read_at: f64,
    /// Looks left to read the rocket pool at the start: until one reads.
    pool_looks: u32,
    /// Ranges of targets the rockets never hit: (metres, passed over until).
    unreached: Vec<(f64, f64)>,
    /// Looks left to read `farm_set_slots` at the start: until every plate reads.
    gear_looks: u32,
}

fn now() -> f64 {
    crate::clock::monotonic()
}

fn sleep(seconds: f64) {
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0)));
}

/// Python's `type(v) is int`.
fn int(value: Option<&Value>) -> Option<i64> {
    value.filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64)
}

fn truthy(value: Option<&Value>) -> bool {
    crate::manual_assist::truthy(value)
}

fn slot_value(state: &SlotState) -> Value {
    json!({"active": state.active, "in_arc": state.in_arc, "reach": state.reach})
}

fn hypot(marker: &Value, point: (f64, f64)) -> f64 {
    let x = marker["x"].as_f64().unwrap_or(0.0);
    let y = marker["y"].as_f64().unwrap_or(0.0);
    (x - point.0).hypot(y - point.1)
}

/// A clicked marker and the selection it made.
struct Picked {
    marker: Value,
    id: u64,
    card: Map<String, Value>,
    snapshot: Option<Arc<Snapshot>>,
}

impl SpectrisFarm {
    pub fn new(mut o: SpectrisFarmOptions) -> Result<Self, Exception> {
        if o.exrun_drones {
            // Checking the plates alone left slot 7 in the gun pool and counted gun 1 as
            // a dark launcher after every F. Use the same fit for detection and restock.
            o.rocket_slots = (2..=7).collect();
            o.gun_slots = vec![1, 8];
            o.farm_set_slots = o.rocket_slots.clone();
            o.prey = "yellow".into();
            o.platforms = false;
            o.drone_max_hp = o.drone_max_hp.min(2000);
            o.drone_rockets.clear();
        }
        let colours = match o.prey.as_str() {
            "yellow" => vec![Colour::Yellow],
            "blue" => vec![Colour::Blue],
            "both" => vec![Colour::Yellow, Colour::Blue],
            _ => return Err(Exception::value("targets")),
        };
        if !(o.platforms || o.drones) {
            return Err(Exception::value("targets"));
        }
        let repair_enabled = o.repair_enabled.clone();
        let auto_repair = AutoRepair::new(Box::new(move || repair_enabled()), o.repair_at, o.repair_wait);
        let mut restock = AmmoRestock::new();
        let restock_enabled = o.restock_enabled.clone();
        restock.enabled = Box::new(move || restock_enabled());
        restock.below = o.restock_below;
        restock.batch = o.restock_batch;
        let core = Core::new("spectris_farm");
        let mut counts = Map::new();
        for key in ["platforms", "drones", "clicks", "stalled", "squad_picks"] {
            counts.insert(key.into(), json!(0));
        }
        core.update(vec![("counts", Value::Object(counts.clone()))]);
        let o_farm_set = !o.farm_set_slots.is_empty();
        Ok(SpectrisFarm { core, o, colours, hulls: VecDeque::new(), guns: false, auto_repair, restock, ammo: None,
                          slots: BTreeMap::new(), look_id: 0, inspected: VecDeque::new(), passed: Vec::new(), finishing: Vec::new(),
                          squad_passed: BTreeMap::new(), reset_view: false, target: None, counts, marker_ids: 0, pool_read_at: now(), pool_looks: 20, unreached: Vec::new(),
                          gear_looks: if o_farm_set { 20 } else { 0 } })
    }

    /// `counts[key] = value`, live in the result as Python's shared dict is.
    fn set_count(&mut self, key: &str, value: i64) {
        self.counts.insert(key.into(), json!(value));
        self.core.update(vec![("counts", Value::Object(self.counts.clone()))]);
    }

    fn add_count(&mut self, key: &str) {
        let value = self.counts.get(key).and_then(Value::as_i64).unwrap_or(0) + 1;
        self.set_count(key, value);
    }

    fn note(&mut self, row: Map<String, Value>) {
        self.inspected.push_back(row);
        if self.inspected.len() > 8 {
            self.inspected.pop_front();
        }
    }

    // Readings.
    fn rockets_firing(&self) -> bool {
        self.o.rocket_slots.iter().any(|slot| self.slots.get(slot).is_some_and(|s| s.active))
    }

    /// Every rocket slot's plate read on its own: the lowest reading and its slot. Launchers can
    /// have pools of their own (live 2026-12-24: the start's shared read said 1443, slots 1
    /// and 8's own missile, while slots 2-7 held 81).
    fn lowest_pool(&self, image: &RgbImage, scale: f64) -> Option<(u8, i64)> {
        self.o.rocket_slots.iter()
            .filter_map(|&slot| (self.o.readers.ammo)(image, scale, &[slot]).map(|ammo| (slot, ammo)))
            .min_by_key(|&(_, ammo)| ammo)
    }

    /// The gun slot with the lowest pool; on a tie the last, whose ammo panel was measured. A pool over
    /// 10,000 shows as ∞ and does not read, so it is never bought for.
    fn lowest_guns(&self, image: &RgbImage, scale: f64) -> Option<(u8, i64)> {
        self.o.gun_slots.iter().rev()
            .filter_map(|&slot| (self.o.readers.ammo)(image, scale, &[slot]).map(|ammo| (slot, ammo)))
            .min_by_key(|&(_, ammo)| ammo)
    }

    /// Rocket slots without the white outline.
    fn dark_rocket_slots(&self) -> Vec<u8> {
        self.o.rocket_slots.iter().copied().filter(|slot| !self.slots.get(slot).is_some_and(|s| s.active)).collect()
    }

    /// The gun slots' white outline, or None when the loadout named no guns.
    fn guns_firing(&self) -> Option<bool> {
        (!self.o.gun_slots.is_empty()).then(|| self.o.gun_slots.iter().any(|slot| self.slots.get(slot).is_some_and(|s| s.active)))
    }

    /// Any rocket slot lit gold: the selected target is where a launcher can reach it.
    fn in_arc(&self) -> bool {
        self.o.rocket_slots.iter().any(|slot| self.slots.get(slot).is_some_and(|s| s.in_arc))
    }

    /// (image, scale) from one fresh capture; the slots read off it.
    fn view(&mut self, ship: &Arc<Ship>) -> Result<(RgbImage, f64), Exception> {
        let image = ship.capture(30.0)?;
        // 2160 px at the 1.3025 4K HUD.
        let scale = ship.scale(ship.latest().as_deref()).filter(|s| *s != 0.0).unwrap_or(image.height() as f64 / 1658.0);
        self.slots = (self.o.readers.slot_states)(&image, scale);
        Ok((image, scale))
    }

    fn hull_check(&mut self, ship: &Arc<Ship>) -> Result<bool, Exception> {
        if ship.hull_lost(ship.latest().as_deref()) {
            self.core.update(vec![("state", json!("recorded")), ("reason", json!("hull_lost"))]);
            return Ok(false);
        }
        let hull = Ship::field(ship.latest().as_deref(), "hull_current").unwrap_or(Value::Null);
        let at = now();
        if let Some(value) = hull.as_f64().filter(|_| hull.is_number()) {
            self.hulls.push_back((at, value));
        }
        while self.hulls.front().is_some_and(|(t, _)| at - t > self.o.hit_window) {
            self.hulls.pop_front();
        }
        self.repair(ship, &hull, at)?;
        Ok(true)
    }

    fn repair(&mut self, ship: &Arc<Ship>, hull: &Value, at: f64) -> Result<(), Exception> {
        let snapshot = ship.latest();
        let maximum = Ship::field(snapshot.as_deref(), "hull_max").unwrap_or(Value::Null);
        let mut failure: Option<Exception> = None;
        let core = self.core.clone();
        let used = {
            let failed = std::cell::RefCell::new(&mut failure);
            let mut size = || match ship.capture(30.0) {
                Ok(image) => image.dimensions(),
                Err(error) => {
                    failed.borrow_mut().get_or_insert(error);
                    (0, 0)
                }
            };
            let mut click = |x, y| {
                if let Err(error) = ship.click(x, y, "spectris_repair", "left") {
                    failed.borrow_mut().get_or_insert(error);
                }
            };
            let mut decide = |kind: &str, detail: Map<String, Value>| {
                core.decide(kind, detail.iter().map(|(k, v)| (k.as_str(), v.clone())).collect());
            };
            self.auto_repair.check(hull, &maximum, ship.scale(snapshot.as_deref()), at, &mut size, &mut click, &mut decide)
        };
        if let Some(error) = failure {
            return Err(error);
        }
        if used {
            let count = self.auto_repair.count as i64;
            self.set_count("repairs", count);
        }
        Ok(())
    }

    /// The hull dropped by more than `hit` within the window: an NPC is shooting us.
    fn under_fire(&self) -> bool {
        let top = self.hulls.iter().map(|(_, h)| *h).fold(f64::NEG_INFINITY, f64::max);
        self.hulls.len() > 1 && top - self.hulls.back().unwrap().1 > self.o.hit
    }

    fn guns_off(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        // G is a toggle the game also clears when the target dies: pressed only while they fire.
        if self.guns && self.guns_firing() == Some(false) {
            self.guns = false;
            ship.remove_cleanup_key("G");
            self.decide("guns_stopped", vec![]);
        }
        if self.guns {
            ship.press("G", Some("spectris_guns_off"))?;
            self.guns = false;
            ship.remove_cleanup_key("G");
            self.decide("guns_off", vec![]);
        }
        Ok(())
    }

    /// Click the marker nearest `point` in a fresh image; its observation or None.
    ///
    /// The marker must still be within `follow` px: a drone that moved off is not clicked at its
    /// old spot, where the click would turn the ship.
    fn select(&mut self, ship: &Arc<Ship>, point: (f64, f64), scale: f64) -> Result<Option<Picked>, Exception> {
        let image = ship.capture(30.0)?;
        let near: Vec<Value> = self.colours.iter().flat_map(|&colour| (self.o.readers.markers)(&image, scale, colour, None))
            .filter(|m| hypot(m, point) <= self.o.follow * scale).collect();
        let mut best: Option<Value> = None;
        for marker in near {
            if best.as_ref().is_none_or(|b| hypot(&marker, point) < hypot(b, point)) {
                best = Some(marker);
            }
        }
        match best {
            None => Ok(None),
            Some(marker) => self.inspect(ship, marker, scale, "spectris_select").map(Some),
        }
    }

    /// Click squadmate `slot`'s target button, re-found in a fresh image; as `select`.
    fn select_squad(&mut self, ship: &Arc<Ship>, slot: i64, scale: f64) -> Result<Option<Picked>, Exception> {
        let image = ship.capture(30.0)?;
        let found = (self.o.readers.squad)(&image, Some(scale));
        let button = found.get("buttons").and_then(Value::as_array).into_iter().flatten()
            .find(|b| b["slot"].as_i64() == Some(slot)).cloned();
        let Some(button) = button else { return Ok(None) };
        let marker = json!({"x": button["point"][0], "y": button["point"][1], "distance": null, "squad_slot": slot});
        self.inspect(ship, marker, scale, "spectris_squad_select").map(Some)
    }

    /// Click `marker`; (marker, card, snapshot) once the card has settled.
    fn inspect(&mut self, ship: &Arc<Ship>, marker: Value, scale: f64, reason: &str) -> Result<Picked, Exception> {
        let at = ship.click(marker["x"].as_i64().unwrap_or(0), marker["y"].as_i64().unwrap_or(0), reason, "left")?;
        self.add_count("clicks");
        let snapshot = ship.fresh(at + self.o.settle, 2.0);
        let card = ship.card(snapshot.as_deref());
        let image = ship.capture(30.0)?;
        self.slots = (self.o.readers.slot_states)(&image, scale);
        self.marker_ids += 1;
        Ok(Picked { marker, id: self.marker_ids, card, snapshot })
    }

    fn kind(&self, card: &Map<String, Value>) -> Option<&'static str> {
        let maximum = int(card.get("max_hp"))?;
        if card.get("present") != Some(&json!(true)) {
            return None;
        }
        if maximum == self.o.platform_hp {
            return Some(if truthy(card.get("current_hp")) { "platform" } else { "dead" });
        }
        Some(if maximum <= self.o.drone_max_hp { "drone" } else { "strong" })
    }

    fn record_probe(&mut self, probe: &Map<String, Value>, marker: &Value, outcome: &str, detail: Vec<(&str, Value)>) {
        let mut event = probe.clone();
        event.insert("outcome".into(), json!(outcome));
        for (key, value) in detail {
            event.insert(key.into(), value);
        }
        self.core.trace(&Value::Object(event));
        if let Some(slot) = marker.get("squad_slot").and_then(Value::as_i64) {
            if outcome.starts_with("fire") {
                self.add_count("squad_picks");
            } else if outcome != "drone_deferred_for_platforms" {
                self.squad_passed.insert(slot, now() + self.o.pass_seconds);
            }
        }
    }

    // States.
    fn state_look(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        if !self.hull_check(ship)? {
            return Ok(None);
        }
        let latest = ship.latest();
        let number = |name| Ship::field(latest.as_deref(), name).filter(Value::is_number).and_then(|v| v.as_f64());
        if let (Some(hull), Some(maximum)) = (number("hull_current"), number("hull_max"))
            && maximum != 0.0 && hull < self.o.hull_rest * maximum && !self.under_fire() {
            // Live, a drone rammed the ship from 2.6 km down to 49 m and took 1170 hull: start
            // nothing new until the hull has regenerated.
            let field = |name| Ship::field(latest.as_deref(), name).unwrap_or(Value::Null);
            self.decide("hull_recovering", vec![("hull", field("hull_current")), ("maximum", field("hull_max"))]);
            return Ok(Some("waiting".into()));
        }
        let (image, scale) = self.view(ship)?;
        if self.o.exrun_drones {
            // A group closed from the right during the first automated run. Avoid taking
            // another target while they are in range. A blue marker alone may be a patrol.
            let nearby: Vec<_> = (self.o.readers.markers)(&image, scale, Colour::Blue, None)
                .iter().filter_map(|m| int(m.get("distance"))).filter(|d| (1..=3000).contains(d)).collect();
            if nearby.len() >= 2 {
                self.decide("colonials_nearby", vec![("distances", json!(nearby))]);
                self.core.update(vec![("state", json!("recorded")), ("reason", json!("colonials_nearby"))]);
                return Ok(None);
            }
        }
        if let Some((x, y)) = crate::notification::ok_button(&image, scale) {
            // A NOTIFICATION dialog ("Hold full - item moved to Locker") sits over the view's centre.
            ship.click(x, y, "spectris_notification_ok", "left")?;
            self.decide("notification_dismissed", vec![]);
            return Ok(Some("look".into()));
        }
        if self.gear_looks > 0 {
            // The user (2026-12-25): each activity has its gear set. Live 2026-12-24 the Fenrir farmed
            // Gemino in its PvP set (launchers 1-3 at 1280 rounds, guns 4-8 at 4936): the 15-rocket
            // budget was a few rockets and 245 targets gave 74 kills. The farm set's warheads share
            // one pool, so their plates read the same.
            let readings: Vec<Option<i64>> = self.o.farm_set_slots.iter().map(|&slot| (self.o.readers.ammo)(&image, scale, &[slot])).collect();
            if readings.iter().all(Option::is_some) {
                self.gear_looks = 0;
                let same = readings.windows(2).all(|pair| pair[0] == pair[1]);
                self.decide(if same { "farm_gear_on" } else { "farm_gear_missing" },
                            vec![("slots", json!(self.o.farm_set_slots)), ("plates", json!(readings))]);
                if !same {
                    self.core.update(vec![("state", json!("recorded")), ("reason", json!("farm_gear_missing"))]);
                    return Ok(None);
                }
            } else {
                self.gear_looks -= 1;
                if self.gear_looks == 0 {
                    self.decide("farm_gear_unread", vec![("plates", json!(readings))]);
                }
            }
        }
        if self.pool_looks > 0 {
            // The user (2026-12-23, 200 rounds left): "Buy more rockets and start farming". The pool is
            // read at the start too, so a low one is topped up before the first target. The first look
            // can come before the HUD factor is measured (live: it read nothing), so it is read again
            // at the next looks until it reads.
            let low = self.lowest_pool(&image, scale);
            self.ammo = low.map(|(_, ammo)| ammo);
            self.pool_read_at = now();
            self.pool_looks = if self.ammo.is_some() { 0 } else { self.pool_looks - 1 };
            self.decide("pool_at_start", vec![("ammo", json!(self.ammo)), ("slot", json!(low.map(|(slot, _)| slot)))]);
            if let Some((slot, _)) = low
                && slot != 0 && self.restock(ship, scale, slot, self.ammo)? {
                let count = self.restock.count as i64;
                self.set_count("restocks", count);
                return Ok(Some("look".into()));
            }
            if self.restock_guns(ship, &image, scale)? {
                return Ok(Some("look".into()));
            }
        }
        // Out of rocket range by its label: not clicked. Three digits are a label partly hidden
        // by a neighbour (2532 read 258), so only four-digit readings are trusted for this.
        let at = now();
        self.passed.retain(|(_, until)| *until > at);
        let mut vision = Map::new();
        let seen: Vec<Value> = self.colours.iter()
            .flat_map(|&colour| (self.o.readers.markers)(&image, scale, colour, Some(&mut vision))).collect();
        self.squad_passed.retain(|_, until| *until > at);
        // Squad buttons do not carry a marker colour. Exrun takes only visible yellow drones.
        let squad: Vec<Value> = if self.o.exrun_drones { Vec::new() } else {
            (self.o.readers.squad)(&image, Some(scale)).get("buttons").and_then(Value::as_array).into_iter()
            .flatten().filter(|b| !b["slot"].as_i64().is_some_and(|s| self.squad_passed.contains_key(&s)))
            .map(|b| json!({"x": b["point"][0], "y": b["point"][1], "distance": null, "squad_slot": b["slot"]})).collect()
        };
        let platform_priority = self.o.platforms && self.o.drones;
        let (mut out_of_range, mut passed_over, mut markers) = (Vec::new(), Vec::new(), Vec::new());
        for marker in &seen {
            if let Some(distance) = int(marker.get("distance")).filter(|d| *d >= 1000) {
                if distance as f64 > self.o.rocket_range {
                    out_of_range.push(marker.clone());
                    continue;
                }
                if self.unreached.iter().any(|(d, until)| *until > at && (distance as f64 - d).abs() <= self.o.pass_metres) {
                    passed_over.push(marker.clone());
                    continue;
                }
                // With platforms first, a strong drone's range can also be a platform's range.
                if !platform_priority && self.passed.iter().any(|(d, _)| (distance as f64 - d).abs() <= self.o.pass_metres) {
                    passed_over.push(marker.clone());
                    continue;
                }
            }
            markers.push(marker.clone());
        }
        let candidates: Vec<Value> = squad.iter().chain(&markers).cloned().collect();
        self.look_id += 1;
        let first = |items: &[Value]| json!(items[..items.len().min(self.o.clicks_per_look)]);
        let excluded = json!({"out_of_rocket_range": {"count": out_of_range.len(), "sample": first(&out_of_range)},
                              "passed_over": {"count": passed_over.len(), "sample": first(&passed_over)}});
        let squad_passed: Vec<i64> = self.squad_passed.keys().copied().collect();
        self.core.trace(&json!({"event": "spectris_target_scan", "look_id": self.look_id, "colour": self.o.prey,
            "frame_size": [image.width(), image.height()], "hud_scale": scale, "vision": vision, "markers_seen": seen.len(),
            "rocket_range": self.o.rocket_range, "rocket_slots": self.o.rocket_slots, "gun_slots": self.o.gun_slots,
            "squad": squad, "squad_passed": squad_passed, "platform_priority": platform_priority,
            "platforms_enabled": self.o.platforms, "drones_enabled": self.o.drones,
            "candidate_count": candidates.len(), "candidates": first(&candidates), "excluded": excluded}));
        let mut tried = 0;
        let mut uninspected: VecDeque<(Value, Option<u64>)> = candidates.iter().map(|c| (c.clone(), None)).collect();
        let mut drones: Vec<(Value, Option<u64>)> = Vec::new();
        let mut last_clicked: Option<u64> = None;
        while (!uninspected.is_empty() || !drones.is_empty()) && !ship.canceled() {
            let choosing_drone = uninspected.is_empty();
            if tried >= self.o.clicks_per_look && !platform_priority && !choosing_drone {
                uninspected.clear(); // the undamaged drones kept aside are still chosen from
                continue;
            }
            if choosing_drone {
                // The nearest scouted drone (live 2026-12-14 the last one clicked, at 2781 m, was
                // taken over two at 1400 m); its rockets fly least.
                let range = |marker: &Value| int(marker.get("distance")).unwrap_or(i64::MAX);
                drones.sort_by_key(|(marker, _)| std::cmp::Reverse(range(marker)));
            }
            let (marker, id) = if choosing_drone { drones.pop().unwrap() } else { uninspected.pop_front().unwrap() };
            let reuse = choosing_drone && id.is_some() && last_clicked == id;
            if !reuse {
                tried += 1;
            }
            let mut probe = Map::new();
            probe.insert("event".into(), json!("spectris_target_probe"));
            probe.insert("look_id".into(), json!(self.look_id));
            probe.insert("attempt".into(), json!(tried));
            probe.insert("requested_marker".into(), marker.clone());
            probe.insert("rocket_range".into(), json!(self.o.rocket_range));
            probe.insert("reused_selection".into(), json!(reuse));
            let (clicked, clicked_id, mut card, snapshot) = if reuse {
                self.view(ship)?;
                let snapshot = ship.latest();
                let card = ship.card(snapshot.as_deref());
                (marker.clone(), id, card, snapshot)
            } else {
                let picked = match marker.get("squad_slot").and_then(Value::as_i64) {
                    Some(slot) => self.select_squad(ship, slot, scale)?,
                    None => self.select(ship, (marker["x"].as_f64().unwrap_or(0.0), marker["y"].as_f64().unwrap_or(0.0)), scale)?,
                };
                let Some(picked) = picked else {
                    self.record_probe(&probe, &marker, "marker_lost_before_click", vec![]);
                    continue;
                };
                last_clicked = Some(picked.id);
                (picked.marker, Some(picked.id), picked.card, picked.snapshot)
            };
            let kind = self.kind(&card);
            probe.insert("clicked_marker".into(), clicked.clone());
            probe.insert("observation_sequence".into(), json!(snapshot.as_ref().map(|s| s.sequence)));
            probe.insert("card".into(), Value::Object(card.clone()));
            probe.insert("kind".into(), json!(kind));
            probe.insert("in_arc".into(), json!(self.in_arc()));
            let rocket_slots: Map<String, Value> = self.o.rocket_slots.iter()
                .map(|slot| (slot.to_string(), self.slots.get(slot).map_or(Value::Null, slot_value))).collect();
            probe.insert("rocket_slots".into(), Value::Object(rocket_slots));
            let label = int(clicked.get("distance")).filter(|d| *d >= 1000);
            if let (Some(label), Some(distance)) = (label, int(card.get("distance")))
                && label != 0 && (distance - label).abs() > self.o.misclick {
                // The click selected something else (live: a label of 2260 opened a card at 3400 m).
                self.note(json!({"label": label, "kind": "misclick", "distance": distance}).as_object().unwrap().clone());
                self.record_probe(&probe, &clicked, "label_card_range_mismatch", vec![]);
                continue;
            }
            if card.get("distance").is_none_or(Value::is_null) && label.is_some_and(|l| l != 0) {
                // The card's range sits on scenery (live: a bright asteroid behind it); the marker's
                // four-digit label is the same range.
                card.insert("distance".into(), clicked["distance"].clone());
            }
            let distance = card.get("distance").cloned().unwrap_or(Value::Null);
            probe.insert("effective_distance".into(), distance.clone());
            let row = json!({"label": clicked.get("distance").cloned().unwrap_or(Value::Null), "kind": kind,
                             "max_hp": card.get("max_hp"), "hp": card.get("current_hp"), "distance": distance});
            self.note(row.as_object().unwrap().clone());
            if !platform_priority && (kind == Some("platform") && !self.o.platforms || kind == Some("strong")) && truthy(Some(&distance)) {
                // A platform stays put (the ship is parked): unwanted, it is passed over for the run.
                let until = if kind == Some("platform") { f64::INFINITY } else { now() + self.o.pass_seconds };
                self.passed.push((distance.as_f64().unwrap_or(0.0), until));
            }
            let range = if truthy(Some(&distance)) { distance.as_f64().unwrap_or(1e9) } else { 1e9 };
            let out_of_range = range > self.o.rocket_range;
            match kind {
                Some("platform") => {
                    let why = if !self.o.platforms { Some("platforms_off") } else if !self.in_arc() { Some("platform_out_of_arc") }
                        else if !truthy(Some(&distance)) { Some("platform_range_unreadable") }
                        else if out_of_range { Some("platform_out_of_rocket_range") } else { None };
                    if let Some(why) = why {
                        self.decide("platform_skipped", vec![("why", json!(why)), ("distance", distance.clone())]);
                        self.record_probe(&probe, &clicked, why, vec![]);
                        continue;
                    }
                    self.record_probe(&probe, &clicked, "fire_platform", vec![]);
                    return self.fire(ship, &card, "platform", clicked.get("squad_slot").and_then(Value::as_i64));
                }
                Some("drone") => {
                    let at = now();
                    self.finishing.retain(|(_, _, until)| *until > at);
                    let finishing = self.finishing.iter().any(|(metres, max_hp, _)| card.get("max_hp") == Some(max_hp)
                        && (range - metres).abs() <= self.o.finishing_metres);
                    // The user (2026-12-25): an NPC turns on the ship only once damaged, so rockets
                    // pre-deal damage from range; an undamaged one inside 1.5 km is left alone.
                    let undamaged = int(card.get("current_hp")).is_some_and(|hp| Some(hp) == int(card.get("max_hp")));
                    let why = if !self.o.drones { Some("drones_off") } else if out_of_range { Some("out_of_rocket_range") }
                        else if finishing { Some("drone_finishing") }
                        else if undamaged && range < self.o.undamaged_min_range { Some("undamaged_too_close") } else { None };
                    if let Some(why) = why {
                        if let Some(last) = self.inspected.back_mut() {
                            last.insert("skipped".into(), json!(why));
                        }
                        self.record_probe(&probe, &clicked, why, vec![]);
                        continue;
                    }
                    if platform_priority && !choosing_drone {
                        // Keep scouting for a platform. Use this selection directly if it is still
                        // current at the end, since the selected marker's bracket cannot be clicked again.
                        drones.push((clicked.clone(), clicked_id));
                        self.record_probe(&probe, &clicked, "drone_deferred_for_platforms", vec![]);
                        continue;
                    }
                    if undamaged && !choosing_drone && clicked.get("squad_slot").is_none() {
                        // A damaged drone is coming at the ship and gets the rockets first (the user
                        // 2026-12-25); undamaged ones wait until the markers have been looked at.
                        drones.push((clicked.clone(), clicked_id));
                        self.record_probe(&probe, &clicked, "drone_deferred_for_damaged", vec![]);
                        continue;
                    }
                    self.record_probe(&probe, &clicked, "fire_drone", vec![]);
                    return self.fire(ship, &card, "drone", clicked.get("squad_slot").and_then(Value::as_i64));
                }
                _ => {}
            }
            if kind == Some("strong") && self.o.drones {
                // Said in the trail: live, the user saw drones in range and no rockets.
                self.decide("drone_too_strong", vec![("max_hp", card.get("max_hp").cloned().unwrap_or(Value::Null)),
                                                     ("limit", json!(self.o.drone_max_hp)), ("distance", distance.clone())]);
            }
            let outcome = match kind {
                Some("strong") => "drone_too_strong",
                Some("dead") => "target_dead",
                _ => "card_unreadable",
            };
            self.record_probe(&probe, &clicked, outcome, vec![]);
        }
        if candidates.is_empty() && ship.card(ship.latest().as_deref()).get("present") == Some(&json!(true)) && !self.reset_view {
            // The game's Target camera looks at the selection: with a far or friendly ship
            // selected, nothing in range was in view (live). C drops the selection, the camera
            // comes back behind the ship.
            ship.press("C", Some("spectris_view_reset"))?;
            self.reset_view = true;
            self.decide("view_reset", vec![]);
            return Ok(Some("look".into()));
        }
        self.reset_view = false;
        let hidden = passed_over.len();
        self.decide("nothing_to_fire", vec![("markers", json!(seen.len() as i64 - out_of_range.len() as i64 - hidden as i64)),
                                            ("tried", json!(tried)), ("passed_over", json!(hidden))]);
        Ok(Some("waiting".into()))
    }

    /// The guns' rounds, bought like the rockets' (the user 2026-12-29: "we should definitely implement
    /// auto restock of the laser ammo"): whether it tried.
    fn restock_guns(&mut self, ship: &Arc<Ship>, image: &RgbImage, scale: f64) -> Result<bool, Exception> {
        let Some((slot, ammo)) = self.lowest_guns(image, scale) else { return Ok(false) };
        self.decide("gun_pool_read", vec![("ammo", json!(ammo)), ("slot", json!(slot))]);
        let tried = self.restock(ship, scale, slot, Some(ammo))?;
        if tried {
            let count = self.restock.count as i64;
            self.set_count("restocks", count);
        }
        Ok(tried)
    }

    /// The shared restock, when slot `slot`'s pool of `pool` rounds is low: whether it tried.
    fn restock(&mut self, ship: &Arc<Ship>, scale: f64, slot: u8, pool: Option<i64>) -> Result<bool, Exception> {
        let mut failure: Option<Exception> = None;
        let core = self.core.clone();
        let ammo = json!(pool);
        let tried = {
            let failed = std::cell::RefCell::new(&mut failure);
            let mut capture = || match ship.capture(30.0) {
                Ok(image) => image,
                Err(error) => {
                    failed.borrow_mut().get_or_insert(error);
                    RgbImage::new(1, 1)
                }
            };
            let mut click = |x, y, button: &str| {
                if let Err(error) = ship.click(x, y, "spectris_restock", button) {
                    failed.borrow_mut().get_or_insert(error);
                }
            };
            let mut decide = |kind: &str, detail: Map<String, Value>| {
                core.decide(kind, detail.iter().map(|(k, v)| (k.as_str(), v.clone())).collect());
            };
            self.restock.check(&ammo, Some(scale), slot, now(), &mut capture, &mut click, &mut decide)
        };
        match failure {
            Some(error) => Err(error),
            None => Ok(tried),
        }
    }

    /// F and G: every rocket and every gun on the selected target, watched until the rockets
    /// stop (it died). F is a toggle: one that turned firing rockets off goes again.
    fn fire(&mut self, ship: &Arc<Ship>, card: &Map<String, Value>, what: &str, squad_slot: Option<i64>) -> Result<Option<String>, Exception> {
        let busy = self.rockets_firing();
        ship.press("F", Some(&format!("spectris_{what}_rockets")))?;
        sleep(self.o.settle);
        let (mut image, mut scale) = self.view(ship)?;
        if busy && !self.rockets_firing() {
            ship.press("F", Some(&format!("spectris_{what}_rockets_again")))?;
            self.decide("f_toggled_off", vec![]);
            sleep(self.o.settle);
            (image, scale) = self.view(ship)?;
        }
        let dark = self.dark_rocket_slots();
        if !dark.is_empty() || now() - self.pool_read_at >= self.o.pool_check_seconds {
            // A launcher F left dark, or a while since the last read: now the pools are worth a read.
            // Launchers can have pools of their own (live 2026-12-23, the Fenrir: Heavy Warheads in 1
            // and 3, another missile in 2), so a pool can run dry while another launcher still lights.
            // And an empty launcher can stay lit (live 2026-12-24 in Gemino: slots 2-7 read 0 under
            // their white outline while slot 1's own missile stayed dark and unread; the farm fired
            // nothing for 10 minutes). So every rocket slot's plate is read on its own and the
            // lowest reading is the pool that counts.
            self.pool_read_at = now();
            let low = self.lowest_pool(&image, scale);
            self.ammo = low.map(|(_, ammo)| ammo);
            self.decide("pool_read", vec![("ammo", json!(self.ammo)), ("slot", json!(low.map(|(slot, _)| slot))),
                                          ("dark", json!(dark))]);
            if let Some((slot, _)) = low
                && slot != 0 && self.restock(ship, scale, slot, self.ammo)? {
                let count = self.restock.count as i64;
                self.set_count("restocks", count);
                return Ok(Some("look".into())); // a fresh look once the panel is closed
            }
            if self.restock_guns(ship, &image, scale)? {
                return Ok(Some("look".into()));
            }
            if self.ammo == Some(0) && !self.rockets_firing() {
                self.core.update(vec![("state", json!("recorded")), ("reason", json!("out_of_ammo"))]);
                return Ok(None);
            }
        }
        if let Some(slot) = squad_slot && !self.rockets_firing() {
            // Live 2026-12-29 in Hatir: a squadmate had selected another squadmate, whose card reads
            // like any target. The game lights no launcher on a friend, and the farm sat on them.
            self.squad_passed.insert(slot, now() + self.o.pass_seconds);
            self.decide("squad_target_dropped", vec![("squad_slot", json!(slot)),
                ("max_hp", card.get("max_hp").cloned().unwrap_or(Value::Null)),
                ("distance", card.get("distance").cloned().unwrap_or(Value::Null))]);
            return Ok(Some("look".into()));
        }
        if !self.o.gun_slots.is_empty() && self.guns_firing() != Some(true) {
            ship.press("G", Some(&format!("spectris_{what}_guns")))?;
            self.guns = true;
            ship.add_cleanup_key("G"); // its off-press passes any gate (a stop, the hull guard)
        }
        let at = now();
        let max_hp = card.get("max_hp").cloned().unwrap_or(Value::Null);
        let distance = card.get("distance").cloned().unwrap_or(Value::Null);
        let budget = (what == "drone").then(|| int(Some(&max_hp))).flatten()
            .and_then(|hp| self.o.drone_rockets.iter().find(|(up_to, _)| hp <= *up_to).map(|(_, rockets)| *rockets));
        self.target = Some(Target { what: what.into(), max_hp: max_hp.clone(), best: int(card.get("current_hp")),
                                    drop_at: at, fired_at: at, distance: distance.clone(), stalled: false, budget,
                                    silent_since: None });
        self.decide(&format!("{what}_fired"), vec![("hp", card.get("current_hp").cloned().unwrap_or(Value::Null)),
                                                   ("max_hp", max_hp), ("distance", distance)]);
        Ok(Some("target".into()))
    }

    fn state_target(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        sleep(self.o.poll);
        if !self.hull_check(ship)? {
            return Ok(None);
        }
        let snapshot = ship.latest();
        self.view(ship)?;
        let at = now();
        let Some(what) = self.target.as_ref().map(|t| t.what.clone()) else { return Ok(Some("look".into())) };
        if let Some(target) = self.target.clone()
            && let Some(budget) = target.budget
            && ((at - target.fired_at) * self.o.rockets_per_second) as i64 >= budget && self.rockets_firing() {
            let fired = ((at - target.fired_at) * self.o.rockets_per_second) as i64;
            // Enough rockets are on their way: F off, they finish it, the next target gets the launchers.
            ship.press("F", Some(&format!("spectris_{what}_budget_spent")))?;
            self.guns_off(ship)?;
            self.finishing.push((int(Some(&target.distance)).unwrap_or(0) as f64, target.max_hp.clone(), at + self.o.pass_seconds));
            self.add_count("budgets_spent");
            self.decide(&format!("{what}_budget_spent"), vec![("rockets", json!(fired)), ("budget", json!(budget)),
                                                              ("max_hp", target.max_hp.clone())]);
            self.target = None;
            return Ok(Some("look".into()));
        }
        let card = ship.card(snapshot.as_deref());
        let alive = card.get("present") == Some(&json!(true)) && int(card.get("current_hp")).is_some_and(|hp| hp > 0)
            && self.target.as_ref().is_some_and(|t| card.get("max_hp") == Some(&t.max_hp));
        if !self.rockets_firing() && alive {
            let target = self.target.as_mut().expect("a target");
            let since = *target.silent_since.get_or_insert(at);
            if since == at {
                self.decide("rockets_paused", vec![("hp", card.get("current_hp").cloned().unwrap_or(Value::Null)),
                                                   ("distance", card.get("distance").cloned().unwrap_or(Value::Null))]);
            }
            if at - since < self.o.silent_seconds {
                self.publish(None, vec![]);
                return Ok(Some("target".into()));
            }
            self.add_count("targets_given_up");
            self.decide(&format!("{what}_given_up"), vec![("quiet_seconds", json!((at - since).round()))]);
            self.target = None;
            self.guns_off(ship)?;
            return Ok(Some("look".into()));
        }
        if let Some(target) = self.target.as_mut() {
            target.silent_since = None;
        }
        if !self.rockets_firing() {
            self.add_count(&format!("{what}s"));
            self.decide(&format!("{what}_down"), vec![]);
            self.target = None;
            self.guns_off(ship)?;
            return Ok(Some("look".into()));
        }
        let hp = int(ship.card(snapshot.as_deref()).get("current_hp"));
        if let (Some(hp), Some(target)) = (hp, self.target.as_mut())
            && target.best.is_none_or(|best| hp < best) {
            target.best = Some(hp);
            target.drop_at = at;
        }
        if let Some(target) = self.target.clone()
            && target.best.is_some() && target.best == int(Some(&target.max_hp)) && at - target.fired_at > UNHIT_SECONDS {
            // Live 2026-12-23 in the Fenrir: a platform at 2918 m, past its Hounders' 2805 m, kept every
            // launcher lit for 12 minutes and never lost a point. F off; it is passed over (a platform
            // for the run, as it stays put).
            ship.press("F", Some(&format!("spectris_{}_unreached", target.what)))?;
            self.guns_off(ship)?;
            let until = if target.what == "platform" { f64::INFINITY } else { at + self.o.pass_seconds };
            self.unreached.push((int(Some(&target.distance)).unwrap_or(0) as f64, until));
            self.add_count("unreached");
            self.decide("target_unreached", vec![("what", json!(target.what)), ("distance", target.distance.clone())]);
            self.target = None;
            return Ok(Some("look".into()));
        }
        self.publish(None, vec![]);
        let stalled = self.target.as_ref().is_some_and(|t| at - t.drop_at > self.o.stall_seconds && !t.stalled);
        if stalled {
            // Every weapon is on it: there is nothing else to fire with, so it stays watched.
            let target = self.target.as_mut().unwrap();
            target.stalled = true;
            let (what, best) = (target.what.clone(), target.best);
            self.add_count("stalled");
            self.decide("target_stalled", vec![("what", json!(what)), ("hp", json!(best))]);
        }
        Ok(Some("target".into()))
    }
}

impl Program for SpectrisFarm {
    fn core(&self) -> &Core {
        &self.core
    }

    fn initial(&self) -> &'static str {
        "look"
    }

    /// Fight on at any live hull (user, 2026-11-22: "If we stop fighting we will definitely die.
    /// We should at most stop looking for new targets"): state_look rests unless under fire.
    fn hull_floor(&self) -> f64 {
        0.0
    }

    /// The watched target's HP sits in every update: a step update carries no extras (live, the
    /// panel's Drone box read "HP —" while the card showed 620 / 825).
    fn loop_fields(&self) -> Map<String, Value> {
        let target = self.target.as_ref();
        let mut fields = Map::new();
        fields.insert("counts".into(), Value::Object(self.counts.clone()));
        fields.insert("engaged".into(), target.map_or(json!({}), |t| json!({"target": t.what})));
        fields.insert("hp".into(), json!(target.and_then(|t| t.best)));
        fields.insert("ammo".into(), json!(self.ammo));
        fields.insert("inspected".into(), json!(self.inspected));
        fields.insert("limits".into(), json!({"platform_hp": self.o.platform_hp, "drone_max_hp": self.o.drone_max_hp,
            "rocket_slots": self.o.rocket_slots, "gun_slots": self.o.gun_slots,
            "platforms": self.o.platforms, "drones": self.o.drones, "rocket_range": self.o.rocket_range, "prey": self.o.prey}));
        fields
    }

    fn begin(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        ship.hud.lock().unwrap_or_else(|e| e.into_inner()).seconds = self.o.hud_lost_seconds;
        Ok(())
    }

    fn cleanup(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        self.guns_off(ship) // a stop or the hull guard mid-fight still switches them off
    }

    fn finish(&mut self, _ship: &Arc<Ship>) -> Vec<(String, Value)> {
        vec![("counts".into(), Value::Object(self.counts.clone())),
             ("target_at_end".into(), json!(self.target.as_ref().map(|t| t.what.clone())))]
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        match name {
            "look" => self.state_look(ship),
            "target" => self.state_target(ship),
            "waiting" => {
                sleep(self.o.look_interval);
                Ok(Some("look".into()))
            }
            other => Err(Exception::new("AttributeError", format!("'SpectrisFarm' object has no attribute 'state_{other}'"))),
        }
    }
}

pub fn run_spectris_farm(output: &Path, farm: SpectrisFarmOptions, options: RunOptions) -> Result<Map<String, Value>, Exception> {
    run_program(&mut SpectrisFarm::new(farm)?, output, options)
}
