//! Change ship at the sector's outpost: the first leg of the activity switcher (`ship_change.py`).
//!
//! The user (2026-11-24): "we should start by going to system map and jump to the same sector
//! where we are to its beacon. Then we will be in dock range after jump". So, from space:
//!
//!   beacon_jump  galaxy map (N), the own sector, its card's Beacon row (0 Tylium); wait out the jump
//!   dock         the outpost's name, turning right in place until it is in view; the DOCK button at the top centre, then the station's button bar
//!   hangar       Hangar, the ship's thumbnail (its name checked against the learnt crop), COMMAND, Ok
//!   undock       UNDOCK once its ~29 s countdown ends; then the sector entry
//!
//! With `undock=false` it stays docked after COMMAND (gear changes come next). With `ship=None` it
//! docks (beacon jump if needed, dock) and stays docked, for the docked screens (gear changes,
//! ui_probe); with `ship=None, undock=true` it only undocks the ship commanded now (after a switch's
//! gear move, which already commanded it).
//!
//! Started docked, it goes straight to the hangar. Every step has a timeout and a concrete cause
//! (an auto stop): beacon_jump_failed, no_beacon_row, dock_not_offered, dock_failed, ship_not_in_hangar,
//! command_failed, undock_failed. Frames of every step are kept in the run folder.
//!
//! Docked there is no hull to read, so the hull gate of other programs is off here (the program's
//! own guard), and the lost-HUD watch is replaced by these timeouts.
//!
//! Deviation: `run_ship_change` takes the program's options and run_program's as two structs.

use crate::exception::Exception;
use crate::galaxy_map::{beacon_point, card_shown, map_shown, sector_point};
use crate::program::{Core, Program, RunOptions, run_program};
use crate::pyjson::{round_int, round_to};
use crate::ship::Ship;
use crate::station::{self, Anchor, Point};
use crate::visible_scan_vision::{clear_near, same_view, view_fingerprint};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SHIPS: [&str; 4] = ["Hel", "Jormung", "Nidhogg", "Fenrir"];
/// Each ship's hull maximum on the flight HUD (live 2026-11-24, the Fenrir 2026-12-22): the ship flown now, without docking.
/// The Nidhogg's is not read yet: it is always docked for.
pub const SHIP_HULL: [(&str, i64); 3] = [("Hel", 5005), ("Jormung", 7147), ("Fenrir", 4719)];

pub type Sleep = Arc<dyn Fn(f64) + Send + Sync>;
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn real_sleep() -> Sleep {
    Arc::new(|seconds: f64| std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0))))
}

pub fn real_clock() -> Clock {
    Arc::new(crate::clock::monotonic)
}

/// `ShipChange(...)`'s keyword arguments, with Python's defaults.
/// Looks (one a second) after which DOCK, still offered, is clicked again.
const DOCK_AGAIN_LOOKS: usize = 5;

/// The longest wait, after undocking or a beacon jump, for the sector-entry banner to go.
const ENTRY_SECONDS: f64 = 15.0;

/// Turns to the right, 28 degrees each, that look all the way round for the outpost.
const CIRCLE_TURNS: usize = 13;
/// Where a right-click turns the ship by 28 degrees: right of the view's middle, in view heights.
const TURN_RIGHT: f64 = 0.46;

pub struct ShipChangeOptions {
    pub undock: bool,
    pub jump_seconds: f64,
    pub dock_seconds: f64,
    pub undock_seconds: f64,
    pub settle: f64,
    pub slots: Option<Vec<Point>>,
    pub names: PathBuf,
    pub sleep: Sleep,
    pub clock: Clock,
}

impl Default for ShipChangeOptions {
    fn default() -> Self {
        ShipChangeOptions { undock: true, jump_seconds: 150.0, dock_seconds: 30.0, undock_seconds: 75.0, settle: 1.5,
                            slots: None, names: station::names(), sleep: real_sleep(), clock: real_clock() }
    }
}

pub struct ShipChange {
    core: Core,
    pub ship_name: Option<String>,
    pub options: ShipChangeOptions,
    pub folder: Option<PathBuf>,
    pub shots: usize,
}

/// A point as Python's tuple in JSON.
fn pair(point: Point) -> Value {
    json!([point.0, point.1])
}

/// Save `image` as `<folder>/<NN>-<label>.png`, counting `shots`; never fails a run.
pub fn keep_frame(folder: Option<&Path>, shots: &mut usize, image: &RgbImage, label: &str) {
    let Some(folder) = folder else { return };
    if image.save(folder.join(format!("{:02}-{label}.png", *shots))).is_ok() {
        *shots += 1;
    }
}

impl ShipChange {
    pub fn new(ship: Option<&str>, options: ShipChangeOptions) -> Result<Self, Exception> {
        if let Some(ship) = ship
            && !SHIPS.contains(&ship) {
            return Err(Exception::value(format!("unknown ship: {ship}")));
        }
        let core = Core::new("ship_change");
        core.update(vec![("ship", json!(ship)), ("steps", json!([]))]);
        Ok(ShipChange { core, ship_name: ship.map(str::to_string), options, folder: None, shots: 0 })
    }

    fn sleep(&self, seconds: f64) {
        (self.options.sleep)(seconds);
    }

    fn clock(&self) -> f64 {
        (self.options.clock)()
    }

    /// Evidence: every step's frame in the run folder.
    fn keep(&mut self, image: &RgbImage, label: &str) {
        keep_frame(self.folder.as_deref(), &mut self.shots, image, label);
    }

    fn fail(&self, cause: &str, detail: Vec<(&str, Value)>) -> Option<String> {
        self.decide(cause, detail);
        self.core.update(vec![("state", json!("recorded")), ("reason", json!(cause))]);
        None
    }

    fn done(&self, step: &str) {
        if let Some(steps) = self.core.result().get_mut("steps").and_then(Value::as_array_mut) {
            steps.push(json!(step));
        }
    }

    fn stay_docked(&self) -> Option<String> {
        self.core.update(vec![("state", json!("recorded")), ("reason", json!("docked"))]);
        None
    }

    fn state_start(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let image = ship.capture(30.0)?;
        // A tooltip left by the mouse (live 2026-11-29: a hold row's, over the station bar after a
        // stopped gear run) hides what is read: off to an empty corner of the view first.
        let (x, y) = station::point(&image, crate::gear::REST, Anchor::Centre, None);
        ship.hover(x, y, "ship_change_rest")?;
        self.sleep(0.8);
        let image = ship.capture(30.0)?;
        self.keep(&image, "start");
        if station::docked(Some(&image), None) {
            self.decide("where", vec![("docked", json!(true))]);
            if self.ship_name.is_none() {
                return Ok(if self.options.undock { Some("undock".into()) } else { self.stay_docked() });
            }
            return Ok(Some("hangar".into()));
        }
        let hull_max = Ship::field(ship.latest().as_deref(), "hull_max");
        let flown = self.ship_name.as_deref().and_then(|name| SHIP_HULL.iter().find(|(n, _)| *n == name)).map(|(_, hull)| *hull);
        if let (Some(hull_max), Some(flown)) = (&hull_max, flown)
            && hull_max.as_f64() == Some(flown as f64) {
            self.decide("where", vec![("docked", json!(false)), ("hull_max", hull_max.clone()), ("already", json!(true))]);
            self.core.update(vec![("state", json!("recorded")), ("reason", json!("ship_already"))]);
            return Ok(None);
        }
        if station::dock_offered(Some(&image), None) || self.select_outpost(ship, &image)?.is_some() {
            self.decide("where", vec![("docked", json!(false)), ("dock_offered", json!(true))]);
            return Ok(Some("dock".into())); // already beside the outpost: no jump needed
        }
        let sector = self.core.get("sector");
        self.decide("where", vec![("docked", json!(false)), ("sector", sector)]);
        Ok(Some("beacon_jump".into()))
    }

    fn state_beacon_jump(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let sector = self.core.get("sector");
        let named = sector.as_str().map(str::to_string);
        ship.press("N", Some("galaxy_map"))?;
        self.sleep(self.options.settle);
        let image = ship.capture(30.0)?;
        let scale = station::scale_of(&image, None);
        let shown = map_shown(Some(&image));
        let point = if shown { sector_point(Some(&image), named.as_deref()) } else { None };
        self.keep(&image, "map");
        let Some(point) = point else {
            self.close_map(ship)?;
            return Ok(self.fail("beacon_jump_failed", vec![("map", json!(shown)), ("sector", sector)]));
        };
        ship.click(point.0, point.1, "galaxy_own_sector", "left")?;
        self.sleep(self.options.settle);
        let card = ship.capture(30.0)?;
        self.keep(&card, "card");
        let at = Some((point.0 as f64, point.1 as f64));
        if !card_shown(Some(&card), at, scale) {
            self.close_map(ship)?;
            return Ok(self.fail("beacon_jump_failed", vec![("sector", sector), ("card", json!(false)), ("point", pair(point))]));
        }
        let Some(row) = beacon_point(Some(&card), at, scale) else {
            // The card opened and offers no Beacon: a home sector (live 2026-12-24 in 47 Tartalon,
            // whose ring station has no DOCK either). No jump was tried, so none failed.
            self.close_map(ship)?;
            return Ok(self.fail("no_beacon_row", vec![("sector", sector)]));
        };
        ship.click(row.0, row.1, "galaxy_jump_beacon", "left")?;
        self.decide("beacon_jump", vec![("sector", sector), ("row", pair(row))]);
        self.sleep(self.options.settle);
        if map_shown(Some(&ship.capture(30.0)?)) {
            self.close_map(ship)?;
        }
        // The jump charges, moves the ship, then enters the sector by itself (10 s) under its landing
        // banner. Live 2026-12-24 in Gemino, under fire in a Freighter in Distress event, it landed
        // 94 s after the click: a fixed wait of 60 s sent the dock step looking for the outpost from
        // the farm spot, and it gave up (dock_not_offered) as the ship arrived.
        let until = self.clock() + self.options.jump_seconds;
        while self.clock() < until && !ship.canceled() {
            self.publish(Some("jumping"), vec![("seconds", json!(round_int(until - self.clock())))]);
            self.sleep(3.0);
            let image = ship.capture(30.0)?;
            if station::dock_offered(Some(&image), None) || crate::sector::entering_banner(&image) {
                self.keep(&image, "arrived");
                // Live 2026-12-25 in Exrun: the first click, on the outpost's name, was sent under the
                // banner and only entered the sector; the outpost stayed unselected (dock_not_offered).
                self.wait_entered(ship, &image)?;
                break;
            }
        }
        self.done("beacon_jump");
        Ok(Some("dock".into()))
    }

    /// The ship enters a sector 10 s after a jump or an undocking, under its banner, which takes the
    /// first click or key for itself: wait until it is gone.
    fn wait_entered(&self, ship: &Arc<Ship>, image: &RgbImage) -> Result<(), Exception> {
        let entered_by = self.clock() + ENTRY_SECONDS;
        let mut entering = crate::sector::entering_banner(image);
        while entering && self.clock() < entered_by && !ship.canceled() {
            self.publish(Some("entering_sector"), Vec::new());
            self.sleep(1.0);
            entering = crate::sector::entering_banner(&ship.capture(30.0)?);
        }
        self.decide("entered", vec![("banner_left", json!(!entering))]);
        Ok(())
    }

    fn close_map(&self, ship: &Arc<Ship>) -> Result<bool, Exception> {
        for key in ["N", "Escape"] {
            ship.press(key, Some("galaxy_map_close"))?;
            self.sleep(self.options.settle);
            if !map_shown(Some(&ship.capture(30.0)?)) {
                return Ok(true);
            }
        }
        Err(Exception::runtime("galaxy_map_left_open"))
    }

    /// DOCK shows once the outpost is selected, by a click on its name (one on its distance label
    /// selects nothing). Friendly (red) names, widest first, until DOCK shows: the frame, or None.
    fn select_outpost(&mut self, ship: &Arc<Ship>, image: &RgbImage) -> Result<Option<RgbImage>, Exception> {
        let scale = ship.scale(ship.latest().as_deref()).filter(|s| *s != 0.0).unwrap_or(1.0);
        let points: Vec<Point> = station::friendly_names(image, scale).into_iter().take(6).collect();
        let mut tried = Vec::new();
        for (x, y) in points {
            if ship.canceled() {
                break;
            }
            ship.click(x, y, "select_outpost", "left")?;
            self.sleep(self.options.settle);
            let image = ship.capture(30.0)?;
            tried.push(pair((x, y)));
            if station::dock_offered(Some(&image), None) {
                self.keep(&image, "outpost-selected");
                self.decide("outpost_selected", vec![("point", pair((x, y))), ("tried", json!(tried.len()))]);
                return Ok(Some(image));
            }
        }
        self.decide("outpost_not_found", vec![("tried", Value::Array(tried))]);
        Ok(None)
    }

    /// Turn the stopped ship to the right, for the outpost's name to come into view.
    fn turn_right(&mut self, ship: &Arc<Ship>, image: &RgbImage) -> Result<(), Exception> {
        let (width, height) = (image.width() as f64, image.height() as f64);
        let (x, y) = (round_int(width / 2.0 + TURN_RIGHT * height), round_int(height / 2.0));
        let Some((x, y)) = clear_near(image, x, y, 0.14, flight_scale(ship)) else {
            self.decide("no_clear_space", Vec::new());
            return Ok(());
        };
        let before = view_fingerprint(image);
        ship.click(x, y, "look_for_outpost", "right")?;
        let seen = settled(ship, before.as_deref(), &self.options.sleep, &self.options.clock)?;
        self.decide("turned", vec![("point", pair((x, y))), ("seen", json!(seen))]);
        if Ship::field(ship.latest().as_deref(), "speed").and_then(|v| v.as_f64()).is_some_and(|speed| speed > 0.0) {
            ship.press("PageDown", Some("look_for_outpost_brake"))?; // the click set the ship moving
        }
        Ok(())
    }

    fn state_dock(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let until = self.clock() + self.options.dock_seconds;
        let mut turns = 0;
        let mut image = ship.capture(30.0)?;
        while !station::dock_offered(Some(&image), None) {
            if (self.clock() >= until && turns >= CIRCLE_TURNS) || ship.canceled() {
                self.keep(&image, "no-dock");
                return Ok(self.fail("dock_not_offered", vec![("turns", json!(turns))]));
            }
            image = match self.select_outpost(ship, &image)? {
                Some(image) => image,
                // Live 2026-12-29 in Hatir the outpost's name was not in the view after the beacon jump,
                // and 21 looks at that same view found nothing. The full circle, flown there next, met
                // only sentry platforms: the outpost is outside it (above, below or too far, not known).
                None => {
                    if turns < CIRCLE_TURNS {
                        self.keep(&image, "look"); // what was in view, for a circle that finds nothing
                        self.turn_right(ship, &image)?;
                        turns += 1;
                    }
                    ship.capture(30.0)?
                }
            };
            if !station::dock_offered(Some(&image), None) {
                self.sleep(1.0);
                image = ship.capture(30.0)?;
            }
        }
        let (x, y) = station::point(&image, station::DOCK, Anchor::Top, flight_scale(ship));
        ship.click(x, y, "dock", "left")?;
        self.decide("dock", vec![("point", pair((x, y)))]);
        let until = self.clock() + self.options.dock_seconds;
        let mut looks = 0;
        while self.clock() < until && !ship.canceled() {
            self.sleep(1.0);
            image = ship.capture(30.0)?;
            looks += 1;
            // Live 2026-12-24 at Gemino (4K): the click 0.3 s after DOCK showed was not taken and the
            // ship sat 31 s beside the outpost (dock_failed); one click on it later docked at once.
            if looks % DOCK_AGAIN_LOOKS == 0 && station::dock_offered(Some(&image), None) {
                let (x, y) = station::point(&image, station::DOCK, Anchor::Top, flight_scale(ship));
                ship.click(x, y, "dock_again", "left")?;
                self.decide("dock_again", vec![("point", pair((x, y))), ("looks", json!(looks))]);
                continue;
            }
            if station::docked(Some(&image), None) {
                self.keep(&image, "docked");
                self.done("dock");
                return Ok(if self.ship_name.is_none() { self.stay_docked() } else { Some("hangar".into()) });
            }
        }
        self.keep(&image, "dock-failed");
        Ok(self.fail("dock_failed", Vec::new()))
    }

    fn state_hangar(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let crops = crate::gear::crops();
        let mut image = ship.capture(30.0)?;
        // The station's scale, measured once on the docked bar: a thumbnail's hover tooltip covers
        // the bar later (live 2026-12-16 at HUD 0.72 the scale fell back to the height rule after
        // the first thumbnail click and the open hangar read gone, hangar_not_open).
        let scale = Some(station::scale_of(&image, None));
        if crate::gear::shop_open(Some(&image), scale, &crops) {
            // Its own bar button shuts it (a toggle); the hangar is not looked for under it.
            let (x, y) = station::point(&image, crate::gear::ITEM_SHOP, Anchor::Bottom, scale);
            ship.click(x, y, "close_item_shop", "left")?;
            self.sleep(self.options.settle);
            image = ship.capture(30.0)?;
            if crate::gear::shop_open(Some(&image), scale, &crops) {
                self.keep(&image, "shop-open");
                return Ok(self.fail("item_shop_not_closed", Vec::new()));
            }
        }
        if !station::hangar_open(Some(&image), scale) {
            let (x, y) = station::point(&image, station::HANGAR, Anchor::Bottom, scale);
            ship.click(x, y, "hangar", "left")?; // a toggle: it would shut an open hangar
            self.sleep(self.options.settle);
            image = ship.capture(30.0)?;
            if !station::hangar_open(Some(&image), scale) {
                self.keep(&image, "no-hangar");
                return Ok(self.fail("hangar_not_opened", Vec::new()));
            }
        }
        let slots = self.options.slots.clone().unwrap_or_else(station::slots);
        let wanted = self.ship_name.clone().unwrap_or_default();
        let mut found = None;
        let mut scores: Vec<Value> = Vec::new();
        let mut raw: Vec<f64> = Vec::new();
        for (index, slot) in slots.iter().enumerate() {
            if !station::hangar_open(Some(&ship.capture(30.0)?), scale) {
                // Each click only on the hangar: a thumbnail's place is an UPGRADE button elsewhere.
                let gone = ship.capture(30.0)?;
                self.keep(&gone, "hangar-gone");
                return Ok(self.fail("hangar_not_open", vec![("slot", json!(index))]));
            }
            let (x, y) = station::point(&image, *slot, Anchor::Centre, scale);
            ship.click(x, y, "hangar_ship", "left")?;
            self.sleep(self.options.settle);
            let shown = ship.capture(30.0)?;
            let score = station::name_score(&shown, &wanted, scale, &self.options.names);
            scores.push(score.map_or(Value::Null, |s| crate::pyjson::float(round_to(s, 2))));
            raw.push(score.unwrap_or(f64::MIN));
            self.keep(&shown, &format!("slot-{index:02}"));
            if score.is_some_and(|s| s >= station::NAME_MATCH) {
                found = Some((index, shown));
                break;
            }
        }
        if found.is_none() {
            // At a small HUD no name reaches NAME_MATCH: the wanted ship's slot is the one whose
            // name fits it clearly best (live 2026-12-16 at HUD 0.72: the Hel 0.80, the next 0.64).
            if let Some(index) = station::clear_best(&raw) {
                if !station::hangar_open(Some(&ship.capture(30.0)?), scale) {
                    let gone = ship.capture(30.0)?;
                    self.keep(&gone, "hangar-gone");
                    return Ok(self.fail("hangar_not_open", vec![("slot", json!(index))]));
                }
                let (x, y) = station::point(&image, slots[index], Anchor::Centre, scale);
                ship.click(x, y, "hangar_ship", "left")?;
                self.sleep(self.options.settle);
                let shown = ship.capture(30.0)?;
                self.keep(&shown, &format!("best-slot-{index:02}"));
                found = Some((index, shown));
            }
        }
        let Some((index, shown)) = found else {
            return Ok(self.fail("ship_not_in_hangar", vec![("scores", Value::Array(scores))]));
        };
        self.decide("ship_found", vec![("slot", json!(index)), ("score", scores[index].clone())]);
        if !station::command_offered(Some(&shown), scale) {
            // The ship flown now: DONE where COMMAND would be, and no confirm. Nothing to click.
            self.decide("ship_flown_now", Vec::new());
            self.done("ship");
            if !self.options.undock {
                self.core.update(vec![("state", json!("recorded")), ("reason", json!("ship_changed_docked"))]);
                return Ok(None);
            }
            return Ok(Some("undock".into()));
        }
        let (x, y) = station::point(&shown, station::COMMAND, Anchor::Centre, scale);
        ship.click(x, y, "command_ship", "left")?;
        self.sleep(self.options.settle);
        let confirm = ship.capture(30.0)?;
        self.keep(&confirm, "confirm");
        let (x, y) = station::point(&shown, station::OK, Anchor::Centre, scale);
        ship.click(x, y, "command_ok", "left")?;
        self.sleep(self.options.settle);
        let commanded = ship.capture(30.0)?;
        self.keep(&commanded, "commanded");
        self.done("ship");
        if !self.options.undock {
            self.core.update(vec![("state", json!("recorded")), ("reason", json!("ship_changed_docked"))]);
            return Ok(None);
        }
        Ok(Some("undock".into()))
    }

    fn state_undock(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let until = self.clock() + self.options.undock_seconds;
        let mut image = ship.capture(30.0)?;
        while self.clock() < until && !ship.canceled() {
            let (x, y) = station::point(&image, station::UNDOCK, Anchor::Top, None);
            ship.click(x, y, "undock", "left")?; // refused by the game while it counts down
            self.sleep(3.0);
            image = ship.capture(30.0)?;
            self.publish(Some("undocking"), vec![("seconds", json!(round_int(until - self.clock())))]);
            if !station::docked(Some(&image), None) {
                // A loading screen first, then the sector entry: done once the flight HUD's hull reads.
                let snapshot = ship.hull_read(crate::clock::monotonic());
                let hull = Ship::field(snapshot.as_deref(), "hull_current");
                let in_space = hull.is_some();
                let undocked = ship.capture(30.0)?;
                self.keep(&undocked, "undocked");
                self.done("undock");
                if self.core.get("sector").is_null() {
                    // Started docked there is no top bar: read it in space, so a switch does not
                    // travel to the sector it is in.
                    if let Ok(frame) = ship.capture(30.0) {
                        self.core.update(vec![("sector", json!(crate::sector::read_sector(&frame, None)))]);
                    }
                }
                self.decide("undocked", vec![("hull", hull.unwrap_or(Value::Null)), ("in_space", json!(in_space))]);
                if !in_space {
                    return Ok(self.fail("undock_unconfirmed", Vec::new()));
                }
                // Live 2026-12-25 in Gemino, scans sent under the banner counted 2 of 48 Z; after it,
                // 14 of 47 on the same field.
                self.wait_entered(ship, &undocked)?;
                // Another ship's hull: the change did not happen, whatever the hangar read said (live
                // 2026-12-24: the Fenrir undocked, 4719, and the run ended ship_changed to the Hel).
                let hull_max = Ship::field(snapshot.as_deref(), "hull_max").and_then(|hull| hull.as_f64());
                if let Some((flown, _)) = SHIP_HULL.iter().find(|(_, hull)| hull_max == Some(*hull as f64))
                    && self.ship_name.as_deref().is_some_and(|wanted| wanted != *flown) {
                    return Ok(self.fail("ship_not_changed", vec![("flown", json!(flown))]));
                }
                self.core.update(vec![("state", json!("recorded")), ("reason", json!("ship_changed"))]);
                return Ok(None);
            }
        }
        self.keep(&image, "undock-failed");
        Ok(self.fail("undock_failed", Vec::new()))
    }
}

impl Program for ShipChange {
    fn core(&self) -> &Core {
        &self.core
    }

    fn hud_watch(&self) -> bool {
        false
    }

    fn loop_fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("ship".into(), json!(self.ship_name));
        fields.insert("steps".into(), self.core.get("steps"));
        fields
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        match name {
            "start" => self.state_start(ship),
            "beacon_jump" => self.state_beacon_jump(ship),
            "dock" => self.state_dock(ship),
            "hangar" => self.state_hangar(ship),
            "undock" => self.state_undock(ship),
            other => Err(Exception::new("AttributeError", format!("'ShipChange' object has no attribute 'state_{other}'"))),
        }
    }
}

/// Until the view has changed from `before` and holds still, 20 s at most; whether it changed.
pub fn settled(ship: &Arc<Ship>, before: Option<&[u8]>, sleep: &Sleep, clock: &Clock) -> Result<bool, Exception> {
    let start = clock();
    let (mut changed, mut still, mut last) = (false, 0, None::<Vec<u8>>);
    while clock() - start < if changed { 20.0 } else { 8.0 } && !ship.canceled() {
        sleep(0.4);
        let current = view_fingerprint(&ship.capture(30.0)?);
        changed = changed || (before.is_some() && current.is_some() && !same_view(before, current.as_deref()));
        still = if same_view(last.as_deref(), current.as_deref()) { still + 1 } else { 0 };
        last = current;
        if changed && still >= 2 {
            break;
        }
    }
    Ok(changed)
}

/// Docked there is no hull: inputs are gated by the stop file and focus only.
/// The measured HUD factor for the in-flight DOCK button: there is no docked bar
/// to size them by, and the height rule is not the player's HUD. Live 2026-12-25 at 4K (HUD
/// 1.51, rule 1.30) six DOCK clicks fell between the button's icon and its label.
fn flight_scale(ship: &Ship) -> Option<f64> {
    ship.scale(ship.latest().as_deref()).filter(|s| *s > 0.0)
}

pub fn run_ship_change(output: &Path, ship: Option<&str>, change: ShipChangeOptions, mut options: RunOptions)
                       -> Result<Map<String, Value>, Exception> {
    let mut program = ShipChange::new(ship, change)?;
    let folder = output.join("frames"); // beside, not inside, the run's own (empty) folder
    std::fs::create_dir_all(&folder).map_err(|e| Exception::new("OSError", e.to_string()))?;
    program.folder = Some(folder);
    options.guard = Some(Arc::new(|_record| true));
    run_program(&mut program, output, options)
}
