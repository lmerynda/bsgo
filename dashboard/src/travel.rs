//! Travel to a named sector by galaxy-map jumps: the activity switcher's second leg (`travel.py`).
//!
//! In space only (docked, every other sector's card has no jump rows). Each hop: galaxy map (N),
//! the destination's circle, its card. With jump rows the destination is in range: the jump takes
//! its Beacon row (it lands at the beacon: in dock range, and where Auto-mine's transit starts).
//! Without rows it is out of range, and the next hop is the sector nearest the destination whose
//! card has rows (its Sector row, the cheaper); Colonial outposts are tried after every other sector.
//!
//! The ship's jump range is not assumed (ships differ: live 2026-11-30 the Jormung reached ~10 LY,
//! and Hatir -> 47 Tartalon, 23 LY, ran out of its four guessed hops). It is learnt from the cards:
//! a card with rows proves the range reaches its distance, one without rows that it does not, so
//! sectors at least that far are no longer opened, on this hop or the next. The jump is waited out
//! until the top bar names another sector, or its red outpost line starts elsewhere (the name before
//! it changed), and the hull reads again; then the next hop. Tylium is paid
//! as the card shows (Bonamist -> Muninn 7.9 LY: 1769 Sector / 3007 Beacon).
//!
//! Every failure is an auto stop with its cause: docked, sector_unread, map_not_shown, no_route,
//! jump_timeout, too_many_hops.
//!
//! Deviations: `run_travel` takes the program's options and run_program's as two structs; an
//! unbounded reach (Python inf, written Infinity) is null in decisions, as a JSON value cannot hold it.

use crate::exception::Exception;
use crate::galaxy_map::{SECTORS, card_shown, colonial, distance_ly, hops_toward, jump_rows, known_sector, map_shown, reads_as,
                        same_sector, sector_point};
use crate::program::{Core, Program, RunOptions, run_program};
use crate::pyjson::{self, round_int};
use crate::sector::{outpost_start, read_sector};
use crate::ship::Ship;
use crate::ship_change::{Clock, Sleep, keep_frame, real_clock, real_sleep};
use crate::station;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `Travel(...)`'s keyword arguments, with Python's defaults.
pub struct TravelOptions {
    pub settle: f64,
    pub jump_seconds: f64,
    pub max_hops: usize,
    pub max_cards: usize,
    pub sleep: Sleep,
    pub clock: Clock,
}

impl Default for TravelOptions {
    fn default() -> Self {
        TravelOptions { settle: 1.5, jump_seconds: 150.0, max_hops: 8, max_cards: 12, sleep: real_sleep(), clock: real_clock() }
    }
}

pub struct Travel {
    core: Core,
    pub target: String,
    pub options: TravelOptions,
    /// The ship's range in LY: at least, under.
    pub reach: [f64; 2],
    pub folder: Option<PathBuf>,
    pub shots: usize,
    pub here: Option<String>,
    /// Where the red outpost line started in the sector the ship is in.
    pub outpost: Option<f64>,
}

fn known(name: &str) -> bool {
    SECTORS.iter().any(|(sector, _)| *sector == name)
}

fn reach_value(reach: &[f64; 2]) -> Value {
    json!([pyjson::float(reach[0]), pyjson::float(reach[1])])
}

impl Travel {
    pub fn new(sector: Option<&str>, options: TravelOptions) -> Result<Self, Exception> {
        let target = sector.unwrap_or("").trim().to_uppercase();
        if !known(&target) {
            return Err(Exception::value(format!("sector_unknown: {}", sector.unwrap_or("None"))));
        }
        let core = Core::new("travel");
        core.update(vec![("target", json!(target)), ("hops", json!([]))]);
        Ok(Travel { core, target, options, reach: [0.0, f64::INFINITY], folder: None, shots: 0, here: None, outpost: None })
    }

    fn sleep(&self, seconds: f64) {
        (self.options.sleep)(seconds);
    }

    fn clock(&self) -> f64 {
        (self.options.clock)()
    }

    fn keep(&mut self, image: &RgbImage, label: &str) {
        keep_frame(self.folder.as_deref(), &mut self.shots, image, label);
    }

    fn fail(&self, cause: &str, detail: Vec<(&str, Value)>) -> Option<String> {
        self.decide(cause, detail);
        self.core.update(vec![("state", json!("recorded")), ("reason", json!(cause))]);
        None
    }

    fn hops(&self) -> Vec<Value> {
        self.core.get("hops").as_array().cloned().unwrap_or_default()
    }

    fn state_where(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        let image = ship.capture(30.0)?;
        self.keep(&image, "where");
        // A read flight speed is space: Spectris' red nebula behind the bottom centre read 0.46-0.5
        // red like the station's button bar (live 2026-12-24: the jump landed, then ended "docked").
        let flying = Ship::field(ship.latest().as_deref(), "speed").is_some_and(|speed| speed.is_number());
        if !flying && station::docked(Some(&image), None) {
            return Ok(self.fail("docked", Vec::new())); // jumps start in space only
        }
        let read = read_sector(&image, None);
        self.outpost = outpost_start(&image);
        let hops = self.hops();
        self.here = if let Some(last) = hops.last() {
            last["to"].as_str().map(str::to_string) // where the last jump went: its top bar read changed
        } else {
            // Live 2026-11-29 21 Tiche read "?1TIOHE": no exact match, so every sector looked like a hop.
            SECTORS.iter().map(|(name, _)| *name).find(|name| same_sector(read.as_deref(), Some(name))).map(str::to_string)
                .or_else(|| known_sector(read.as_deref()).map(str::to_string)).or_else(|| read.clone())
        };
        self.decide("where", vec![("sector", json!(self.here)), ("read", json!(read)), ("target", json!(self.target))]);
        let Some(here) = self.here.clone().filter(|h| !h.is_empty()) else {
            return Ok(self.fail("sector_unread", Vec::new()));
        };
        if here == self.target {
            self.core.update(vec![("state", json!("recorded")), ("reason", json!("arrived")), ("sector", json!(here))]);
            return Ok(None);
        }
        if hops.len() >= self.options.max_hops {
            return Ok(self.fail("too_many_hops", Vec::new()));
        }
        Ok(Some("hop".into()))
    }

    /// Click `sector` on the open map: its jump rows, or None when no card showed.
    fn open_card(&mut self, ship: &Arc<Ship>, sector: &str) -> Result<Option<Vec<(i64, i64)>>, Exception> {
        let image = ship.capture(30.0)?;
        let Some(point) = sector_point(Some(&image), Some(sector)) else { return Ok(None) };
        ship.click(point.0, point.1, "galaxy_sector", "left")?;
        self.sleep(self.options.settle);
        let card = ship.capture(30.0)?;
        let scale = station::scale_of(&card, None);
        self.keep(&card, &format!("card-{}", sector.replace(' ', "_")));
        let at = Some((point.0 as f64, point.1 as f64));
        if !card_shown(Some(&card), at, scale) {
            return Ok(None);
        }
        let rows = jump_rows(Some(&card), at, scale);
        if let Some(here) = self.here.as_deref().filter(|h| known(h)) {
            // What the card says of the ship's range.
            let distance = distance_ly(here, sector);
            if rows.is_empty() {
                self.reach[1] = self.reach[1].min(distance);
            } else {
                self.reach[0] = self.reach[0].max(distance);
            }
        }
        Ok(Some(rows))
    }

    fn state_hop(&mut self, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        ship.press("N", Some("galaxy_map"))?;
        self.sleep(self.options.settle);
        if !map_shown(Some(&ship.capture(30.0)?)) {
            return Ok(self.fail("map_not_shown", Vec::new()));
        }
        let target = self.target.clone();
        let rows = self.open_card(ship, &target)?;
        // In range: the destination's Beacon row.
        let (mut hop, mut row) = (target.clone(), rows.and_then(|rows| rows.last().copied()));
        let mut tried: Vec<String> = if row.is_some() { Vec::new() } else { vec![target.clone()] };
        let mut skipped: Vec<String> = Vec::new();
        if row.is_none() {
            let image = ship.capture(30.0)?; // the map: Colonial outposts are hops of last resort
            let here = self.here.clone().unwrap_or_default();
            let mut names = hops_toward(&here, &target);
            names.sort_by_key(|name| colonial(&image, Some(name))); // stable, as Python's sorted
            for name in names {
                if known(&here) && distance_ly(&here, name) >= self.reach[1] {
                    skipped.push(name.into()); // past a card without rows: out of range
                    continue;
                }
                if tried.len() >= self.options.max_cards {
                    break;
                }
                let rows = self.open_card(ship, name)?;
                tried.push(name.into());
                if let Some(first) = rows.and_then(|rows| rows.first().copied()) {
                    (hop, row) = (name.to_string(), Some(first)); // a hop on the way: its Sector row
                    break;
                }
            }
        }
        let Some(row) = row else {
            self.close_map(ship)?;
            return Ok(self.fail("no_route", vec![("here", json!(self.here)), ("tried", json!(tried)), ("reach", reach_value(&self.reach))]));
        };
        ship.click(row.0, row.1, "galaxy_jump", "left")?;
        let out_of_range: Vec<String> = if hop != target { tried[..tried.len() - 1].to_vec() } else { Vec::new() };
        self.decide("jump", vec![("to", json!(hop)), ("row", json!([row.0, row.1])), ("beacon", json!(hop == target)),
                                 ("out_of_range", json!(out_of_range)), ("skipped", json!(skipped.len())),
                                 ("reach", reach_value(&self.reach))]);
        self.sleep(self.options.settle);
        let image = ship.capture(30.0)?;
        if map_shown(Some(&image)) {
            self.close_map(ship)?;
        }
        // The jump row lies over the weapon slots once the map closes, and the resting mouse kept a
        // slot's tooltip over the speed readout: the fly_to after this jump ended speed_unread (live
        // 2026-12-24, 4K). Rest it on open space above the ship.
        ship.hover(image.width() as i64 / 2, image.height() as i64 * 3 / 10, "galaxy_jump_mouse_off_hud")?;
        self.wait_jump(ship, &hop)
    }

    /// Until the top bar names another sector and the hull reads; frames of the way kept.
    fn wait_jump(&mut self, ship: &Arc<Ship>, hop: &str) -> Result<Option<String>, Exception> {
        let (start, mut last) = (self.clock(), None);
        let mut line: Option<f64> = None; // the outpost line's start at the look before
        while self.clock() < start + self.options.jump_seconds && !ship.canceled() {
            self.sleep(3.0);
            let image = ship.capture(30.0)?;
            let seconds = round_int(self.clock() - start);
            if Some(seconds.div_euclid(10)) != last {
                last = Some(seconds.div_euclid(10));
                self.keep(&image, &format!("jump-{seconds:03}s"));
            }
            self.publish(Some("jumping"), vec![("to", json!(hop)), ("seconds", json!(seconds))]);
            // Live 2026-12-20 in Hatir: a drone destroyed the ship during the jump's countdown, and the
            // run waited out its 150 s and handed over a jump_timeout.
            if Ship::field(ship.latest().as_deref(), "hull_current").and_then(|hull| hull.as_f64()) == Some(0.0) {
                return Ok(self.fail("destroyed", vec![("to", json!(hop)), ("seconds", json!(seconds))]));
            }
            let read = read_sector(&image, None);
            // Live 2026-12-23 in Hatir: the sun stood white behind the white name, which never read, and a
            // jump that had landed after 31 s ended as a jump_timeout. Two looks alike: not a passing patch.
            let now = outpost_start(&image);
            let same = |a: Option<f64>, b: Option<f64>| a.zip(b).is_some_and(|(a, b)| (a - b).abs() <= 6.);
            let moved = self.outpost.is_some() && same(now, line) && !same(now, self.outpost);
            line = now;
            if (moved || reads_as(read.as_deref(), Some(hop), self.here.as_deref()))
                && Ship::field(ship.latest().as_deref(), "hull_current").is_some() {
                if let Some(hops) = self.core.result().get_mut("hops").and_then(Value::as_array_mut) {
                    hops.push(json!({"from": self.here, "to": hop, "seconds": seconds, "read": read}));
                }
                self.decide("arrived", vec![("sector", json!(hop)), ("read", json!(read)), ("line_moved", json!(moved)), ("seconds", json!(seconds))]);
                return Ok(Some("where".into()));
            }
        }
        Ok(self.fail("jump_timeout", vec![("to", json!(hop))]))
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
}

impl Program for Travel {
    fn core(&self) -> &Core {
        &self.core
    }

    fn initial(&self) -> &'static str {
        "where"
    }

    /// The jump and its loading screens hide the HUD: timeouts instead.
    fn hud_watch(&self) -> bool {
        false
    }

    fn loop_fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("target".into(), json!(self.target));
        fields.insert("hops".into(), self.core.get("hops"));
        fields.insert("here".into(), json!(self.here));
        fields
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        match name {
            "where" => self.state_where(ship),
            "hop" => self.state_hop(ship),
            other => Err(Exception::new("AttributeError", format!("'Travel' object has no attribute 'state_{other}'"))),
        }
    }
}

/// The jump has no hull to read: inputs are gated by the stop file and focus only.
pub fn run_travel(output: &Path, sector: Option<&str>, travel: TravelOptions, mut options: RunOptions)
                  -> Result<Map<String, Value>, Exception> {
    let mut program = Travel::new(sector, travel)?;
    let folder = output.join("frames");
    std::fs::create_dir_all(&folder).map_err(|e| Exception::new("OSError", e.to_string()))?;
    program.folder = Some(folder);
    options.guard = Some(Arc::new(|_record| true));
    run_program(&mut program, output, options)
}
