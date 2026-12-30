//! Fly to a farm spot by the sector map's coordinates (docs/design/fly-to-spot.md).
//!
//! The map (M) gives the position, never the heading, so the routine measures: it flies a short leg,
//! reads the map again, and the displacement is the heading. A right-click on empty space turns the
//! ship to that point of the view; each following leg corrects what the last one missed. The ship
//! keeps the roll its turns leave it with, so the view's up is seldom the map's: a leg that went
//! elsewhere than aimed gives the roll away (Attitude::seen). The map's scale is learnt the same way, from the metres flown (speed over time) per unit moved.
//!
//!   locate  open the map, read "x, y, z" twice alike, close it; within ARRIVE_M of the spot: done
//!   probe   heading unknown: a short leg straight ahead, turning first while something is there
//!   leg     turn to the spot (or round a known large body on the way), fly, brake to stop there
//!   face    turn to the point the farm looks at, then nose down where the spot says so
//!
//! A spot with a climb flies straight up to that height first (Spectris: from the beacon). Legs of
//! BOOST_M or more add the booster to full throttle.
//!
//! Ends `at_spot`, or stops by itself with its cause: map_unread, did_not_move, no_headway,
//! speed_unread, steering_failed, stop_not_observed, spot_not_reached, hull_below_half, destroyed.
//! The map covers the HUD, so no hull reads there: input is gated by the stop file and focus, and the
//! hull is watched while flying.

use crate::exception::Exception;
use crate::program::{Core, Program, RunOptions, run_program};
use crate::pyjson::round_to;
use crate::ship::Ship;
use crate::ship_change::{Clock, Sleep, keep_frame, real_clock, real_sleep, settled};
use crate::system_map::{Position, coordinates, shown};
use crate::visible_scan_vision::{clear_near, view_fingerprint};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Spot {
    pub at: Position,
    /// Climbed to first, straight up; only the height counts.
    pub climb: Option<f64>,
    /// What the farm looks at from its spot: x, y, z.
    pub face: Position,
    /// After facing, one click low in the view: nose down.
    pub nose_down: bool,
    /// Bodies to fly round: x, y, radius in map units.
    pub around: &'static [(f64, f64, f64)],
}

/// By activity (activities::ACTIVITIES, arrive "spot").
pub const SPOTS: &[(&str, Spot)] = &[
    // 276 Exrun, live 2026-12-29: above the central ring, nose toward alpha. From this
    // position the stationary Fenrir cleared 14 Hunters and Seekers without taking damage.
    // Climb on the way in so the final approach passes over the belt.
    ("exrun_drones", Spot {
        at: [12.0, -12.0, 33.5],
        climb: Some(36.0),
        face: [0.0, 0.0, 0.0],
        nose_down: false,
        around: &[],
    }),
    // The user (2026-12-22): "This is where we should move to start Gemino farm", within 400 m, read
    // off the map there. The ship faced the near planetoid. Around: off the same map, the planetoids,
    // and the blue structure at the centre inside its yellow ring. The last five: the four Cylon stations
    // and the capital ship parked among them, by the beacon, at the same places in both flights' maps of
    // 2026-12-24; the second flight rammed the capital ship.
    ("gemino_farm", Spot {
        at: [85.8, 56.1, 0.0],
        climb: None,
        face: [73.0, -22.0, 0.0],
        nose_down: false,
        around: &[(0.0, 0.0, 45.0), (73.0, -22.0, 14.0), (65.0, -65.0, 14.0), (-31.6, 71.2, 14.0), (14.9, 80.8, 14.0),
                  (-15.6, 90.0, 8.0), (-60.0, 55.0, 6.0), (-18.7, 42.8, 8.0),
                  (44.3, 67.1, 3.5), (76.7, 59.0, 3.5), (56.3, 46.8, 3.5), (64.5, 79.3, 3.5), (60.5, 63.2, 4.5)],
    }),
    // The user (2026-12-25), for asteroid scans while Hatir is Colonial: "Try Gemini, right from
    // the outpost, maintain planetoid to the left side while outpost is behind you." At: where the
    // beacon jumps landed by the outpost (51.2-51.7, 58.1-61.7 on 2026-12-24); the outpost was down
    // (progress 80%) that night. Face: the planetoid west of it, to turn from.
    ("gemino_scan", Spot {
        at: [51.5, 60.0, 0.0],
        climb: None,
        face: [14.9, 80.8, 0.0],
        nose_down: false,
        around: &[(0.0, 0.0, 45.0), (73.0, -22.0, 14.0), (65.0, -65.0, 14.0), (-31.6, 71.2, 14.0), (14.9, 80.8, 14.0),
                  (-15.6, 90.0, 8.0), (-60.0, 55.0, 6.0), (-18.7, 42.8, 8.0),
                  (44.3, 67.1, 3.5), (76.7, 59.0, 3.5), (56.3, 46.8, 3.5), (64.5, 79.3, 3.5), (60.5, 63.2, 4.5)],
    }),
    // The user (2026-12-23), flown in the Fenrir: from the beacon straight up to 49.4 ("only height is
    // relevant"), then to about 4 km from the only planetoid: "This is our exact spot all 3
    // coordinates". There: "turn the ship facing space in between two platforms first. And then move
    // nose down by clicking at the bottom of the screen as that provides better camera angle for OCR".
    // Face: the platforms lie well below the spot, near the planetoid's plane (live 2026-12-24: with
    // the cluster centred, a leg went 47.0, -8.0, 34.6 -> 44.4, -11.4, 28.0, 57 degrees down; the
    // markers read 2834-3285 m, about 45 units on).
    ("spectris_farm", Spot {
        at: [47.7, -7.2, 32.8],
        climb: Some(49.4),
        face: [32.1, -27.5, -3.2],
        nose_down: true,
        around: &[],
    }),
    // The user (2026-12-15): Hatir mining starts at 73.8, -69.1, 0.8, "facing the first planetoid
    // right of the outpost"; 2026-12-24: "Asteroid mining happens towards the planetoid to the right
    // from the outpost". That planetoid, off the map from the beacon (61.0, -85.6): about 74, -12.
    ("hatir_mining", Spot {
        at: [73.8, -69.1, 0.8],
        climb: None,
        face: [74.3, -12.2, 0.0],
        nose_down: false,
        // That planetoid. Live 2026-12-24, arriving from Calibaan at 100.9, 35.1, the straight leg
        // passed 13.6 units from its centre, rammed it and slid off to 148.4, 11.8.
        around: &[(74.3, -12.2, 14.0)],
    }),
    // The user (2026-12-27): "Try calibaan as we were doing yesterday"; the jump-in point by the
    // planetoid, among big rocks, "we are in a good spot". Since Calibaan has an outpost the jump lands
    // at its beacon (-15.9, -51.6). Face and around: the big rocks off the system map from there.
    ("calibaan_mining", Spot {
        at: [8.9, -98.0, -2.2],
        climb: None,
        face: [40.0, -81.0, 0.0],
        nose_down: false,
        around: &[(28.0, -35.0, 12.0), (40.0, -81.0, 12.0)],
    }),
    // The user (2026-12-25), while Hatir is Colonial: "try exrun to the left from the outpost". The
    // outpost sits at 92.7, -34.8, -2.3 (read off the map docked out); left on the map, ~3 km out.
    // Around: the planetoids off the same map.
    ("exrun_mining", Spot {
        at: [50.0, -35.0, -2.0],
        climb: None,
        face: [0.0, 0.0, 0.0],
        nose_down: false,
        around: &[(-75.0, 2.0, 10.0), (51.0, 52.0, 10.0), (-2.0, -71.0, 10.0), (-87.0, -79.0, 10.0)],
    }),
    // The user (2026-12-29), of the Cylons fighting between the Battlestar and the Basestar in Hatir:
    // "let's fly close to them, but better move around the map so that we don't bump into anybody".
    // Off the system map seen from above and from below that day: the group round -1, -90, 5; the
    // Basestar 13.7, -93.5 (scenery, nothing to hit: the user) and the Battlestar -21.7, -91.5; the outpost 60, -88 with sentry platforms
    // at x 48 and 72, y -76 and -100. The user drew the way on that picture: out of the outpost, along
    // the outside past the Basestar's arms, then in between the group and the Battlestar. One flight
    // each: `hatir_outside`, `hatir_battle_outside`, `hatir_battle`.
    ("hatir_outside", Spot {
        at: [61.0, -118.0, 14.0],
        climb: None,
        face: [-10.0, -118.0, 8.0],
        nose_down: false,
        around: &[],
    }),
    ("hatir_battle_outside", Spot {
        at: [-10.0, -118.0, 8.0],
        climb: None,
        face: [-10.0, -98.0, 5.0],
        nose_down: false,
        around: &[],
    }),
    ("hatir_battle", Spot {
        at: [-10.0, -98.0, 5.0],
        climb: None,
        face: [0.0, -90.0, 5.0],
        nose_down: false,
        around: &[],
    }),
];

pub fn spot_named(name: &str) -> Option<&'static Spot> {
    SPOTS.iter().find(|(n, _)| *n == name).map(|(_, spot)| spot)
}

/// The user's accuracy.
pub const ARRIVE_M: f64 = 400.0;
/// Metres per map unit until a leg has measured it (2026-12-22: Vipers at 2575 and 2729 m stood
/// 37-38 units off, 69-72 m each); on arrival the cautious value counts.
const SCALE_M: f64 = 70.0;
const SCALE_CAUTIOUS_M: f64 = 80.0;
/// The line ships' braking, m/s2: coasting to a stop from v takes v2 / 2a.
const BRAKE: f64 = 2.75;
/// The view's focal length over its height: a 60 degree vertical field of view (2026-12-22: angles
/// between bodies matched the map; Hatir 2026-12-16: 670 px of 1440 turned about 30 degrees).
const FOCAL: f64 = 0.866;
/// Degrees: smaller errors are flown and corrected on the next leg (the own ship covers the middle
/// of the view); the largest turn per click keeps clear of the HUD.
const SMALL_TURN: f64 = 10.0;
const YAW_STEP: f64 = 28.0;
const PITCH_UP: f64 = 20.0;
const PITCH_DOWN: f64 = 10.8;
/// Degrees between where a leg should have gone and went, past which the steering is not trusted.
const TRUSTED: f64 = 20.0;
const PROBE_M: f64 = 250.0;
/// Seconds a first speed read is waited for before a leg.
const SPEED_WAIT: f64 = 20.0;
/// The longest leg while the last one did not go where it was pointed.
const UNSURE_LEG_M: f64 = 700.0;
/// Map units under the climb height that count as there; nearer the spot than this, no climb.
const CLIMB_SLACK: f64 = 3.0;
const CLIMB_SKIP: f64 = 15.0;
/// Degrees the climb rises at, toward the spot: it closes in while it climbs.
const CLIMB_PITCH: f64 = 35.0;
/// Legs this long get the booster too (the user 2026-12-23: "full throttle with booster while we
/// transition over target distances. Just slow down as we approach").
const BOOST_M: f64 = 1500.0;
/// The booster right of the radar, HUD units from the bottom middle (4K at 1.5124: 2250, 1890).
const BOOSTER: (f64, f64) = (218.2, -178.5);
/// The booster button's face, HUD units from the bottom middle (4K at 1.5124: x 2192-2222, y
/// 1862-1882), and the brightness (mean of each pixel's darkest channel) over which it is lit: off
/// 10-14, off under the mouse 84-86, lit 173-174 (live 2026-12-23).
const BOOSTER_FACE: (f64, f64, f64, f64) = (179.8, -197.0, 199.7, -183.8);
const BOOSTER_LIT: f64 = 130.0;

/// Only the Exrun drone approach uses this reader, including during a boosted leg.
pub type BlueRanges = Arc<dyn Fn(&RgbImage, f64) -> Vec<i64> + Send + Sync>;

pub struct FlyOptions {
    pub blue_ranges: BlueRanges,
    pub settle: f64,
    pub max_legs: usize,
    pub max_seconds: f64,
    pub sleep: Sleep,
    pub clock: Clock,
}

impl Default for FlyOptions {
    fn default() -> Self {
        let blue_ranges = Arc::new(|image: &RgbImage, scale| {
            use crate::spectris_vision::{Colour, colour_markers};
            colour_markers(image, scale, Colour::Blue, None).into_iter().map(|m| m.distance).collect()
        });
        FlyOptions { blue_ranges, settle: 0.7, max_legs: 16, max_seconds: 1200.0, sleep: real_sleep(), clock: real_clock() }
    }
}

/// Degrees between where a leg was aimed and went, past which the roll is measured anew, and how near
/// a roll must bring the two to be believed.
const ROLL_OFF: f64 = 10.0;
const ROLL_FITS: f64 = 15.0;

/// Where the ship points and which way its top does, unit vectors on the map's axes.
///
/// Live 2026-12-24 in Spectris: turned 90 degrees up and round, the ship kept its roll for good (the
/// next run began upside down, and every turn "up" took it down). With the roll kept, the turns of
/// both failed flights predict all six legs within 5 degrees; taken as level they were 40-160 off.
#[derive(Clone, Copy, Debug)]
pub struct Attitude {
    pub forward: Position,
    pub up: Position,
}

impl Attitude {
    /// Pointing `forward`, rolled `roll` degrees from level.
    pub fn rolled(forward: Position, roll: f64) -> Attitude {
        let level = plus([0.0, 0.0, 1.0], forward, -forward[2]);
        let level = if length(level) < 1e-6 { [1.0, 0.0, 0.0] } else { unit(level) };
        Attitude { forward, up: rotated(level, forward, roll.to_radians()) }
    }

    fn right(&self) -> Position {
        cross(self.forward, self.up)
    }

    /// Turned the shortest way to point `forward`.
    pub fn toward(&self, forward: Position) -> Attitude {
        let axis = cross(self.forward, forward);
        let sine = length(axis);
        let up = if sine < 1e-9 { self.up } else { rotated(self.up, axis.map(|v| v / sine), sine.atan2(dot(self.forward, forward))) };
        Attitude { forward, up: unit(plus(up, forward, -dot(up, forward))) }
    }

    /// Turned to the point of the view `right` and `up` degrees off its middle.
    pub fn clicked(&self, right: f64, up: f64) -> Attitude {
        let point = plus(plus(self.forward, self.right(), right.to_radians().tan()), self.up, up.to_radians().tan());
        self.toward(unit(point))
    }

    /// The degrees right and up in the view to turn toward `to`.
    fn way_to(&self, to: Position) -> (f64, f64) {
        let (right, up) = (dot(to, self.right()), dot(to, self.up));
        let (side, left) = (right.hypot(up), between(self.forward, to));
        if side < 1e-6 { (left, 0.0) } else { (left * right / side, left * up / side) }
    }

    /// The attitude after `turns` from `start` once the map showed the ship went `went`: the roll it
    /// was thought to have, or the one at the start that explains where the turns led.
    pub fn seen(start: Attitude, turns: &[(f64, f64)], went: Position) -> Attitude {
        let after = |start: Attitude| turns.iter().fold(start, |now, &(right, up)| now.clicked(right, up));
        let thought = after(start);
        if between(thought.forward, went) <= ROLL_OFF {
            return thought.toward(went);
        }
        let fits = (0..72).map(|step| after(Attitude::rolled(start.forward, step as f64 * 5.0)))
            .min_by(|a, b| between(a.forward, went).total_cmp(&between(b.forward, went)))
            .filter(|best| between(best.forward, went) <= ROLL_FITS);
        fits.unwrap_or(thought).toward(went)
    }
}

fn minus(a: Position, b: Position) -> Position {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(v: Position) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn plus(a: Position, b: Position, times: f64) -> Position {
    [a[0] + b[0] * times, a[1] + b[1] * times, a[2] + b[2] * times]
}

fn dot(a: Position, b: Position) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Position, b: Position) -> Position {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(v: Position) -> Position {
    v.map(|part| part / length(v))
}

/// `v` turned about the unit vector `axis`.
fn rotated(v: Position, axis: Position, radians: f64) -> Position {
    let (sin, cos) = radians.sin_cos();
    plus(plus(v.map(|part| part * cos), cross(axis, v), sin), axis, dot(axis, v) * (1.0 - cos))
}

/// Degrees, for the log: yaw anticlockwise from the map's x, pitch up.
fn yaw_pitch(v: Position) -> (f64, f64) {
    (v[1].atan2(v[0]).to_degrees(), v[2].atan2(v[0].hypot(v[1])).to_degrees())
}

/// Degrees between two unit vectors.
fn between(a: Position, b: Position) -> f64 {
    dot(a, b).clamp(-1.0, 1.0).acos().to_degrees()
}

/// The climb's goal: `height`, reached at CLIMB_PITCH on the way toward `spot` (no further than it).
pub fn climb_goal(at: Position, spot: Position, height: f64) -> Position {
    let (dx, dy) = (spot[0] - at[0], spot[1] - at[1]);
    let flat = dx.hypot(dy);
    let reach = ((height - at[2]).max(0.0) / CLIMB_PITCH.to_radians().tan()).min(flat);
    if flat == 0.0 {
        return [at[0], at[1], height];
    }
    [at[0] + dx / flat * reach, at[1] + dy / flat * reach, height]
}

/// Whether a leg of `metres` that moved the ship `units` can have been a straight one.
///
/// Live 2026-12-24 in Gemino: a leg that rammed the capital ship by the beacon flew 837 m for 5.1 units
/// and left the ship pointing 85 degrees from the way it had moved (its icon on the map).
pub fn straight(metres: f64, units: f64) -> bool {
    metres < 0.8 * PROBE_M || (50.0..=100.0).contains(&(metres / units))
}

/// Where to fly now: `to`, or beside the first body the straight way there would pass too near.
pub fn waypoint(from: Position, to: Position, around: &[(f64, f64, f64)]) -> Position {
    const MARGIN: f64 = 4.0;
    /// Units clear of a body's edge, by its radius: small ones stand close together.
    const BESIDE: (f64, f64) = (5.0, 12.0);
    let way = [to[0] - from[0], to[1] - from[1]];
    let long = way[0].hypot(way[1]);
    if long < 1.0 {
        return to;
    }
    let ahead = [way[0] / long, way[1] / long];
    let mut first: Option<(f64, Position)> = None;
    for &(x, y, radius) in around {
        let from_body = (from[0] - x).hypot(from[1] - y);
        // Already near it: keep from getting much nearer, but do not flee.
        let beside = radius + radius.clamp(BESIDE.0, BESIDE.1);
        let radius = radius.min(from_body - MARGIN - 1.0);
        let along = (x - from[0]) * ahead[0] + (y - from[1]) * ahead[1];
        if radius <= 0.0 || along <= 0.0 || along >= long {
            continue;
        }
        let nearest = [from[0] + ahead[0] * along - x, from[1] + ahead[1] * along - y];
        let miss = nearest[0].hypot(nearest[1]);
        if miss >= radius + MARGIN || first.is_some_and(|(a, _)| a <= along) {
            continue;
        }
        let side = if miss > 0.5 { [nearest[0] / miss, nearest[1] / miss] } else { [-ahead[1], ahead[0]] };
        first = Some((along, [x + side[0] * beside, y + side[1] * beside, to[2]]));
    }
    first.map_or(to, |(_, beside)| beside)
}

pub struct FlyTo {
    core: Core,
    exrun: bool,
    spot: &'static Spot,
    pub options: FlyOptions,
    folder: Option<PathBuf>,
    shots: usize,
    started: f64,
    at: Option<Position>,
    attitude: Option<Attitude>,
    /// The attitude the map last gave, and the turns since: degrees right and up in the view.
    turned_from: Option<Attitude>,
    turns: Vec<(f64, f64)>,
    /// The leg just flown: where it began and its metres.
    leg: Option<(Position, f64)>,
    legs: usize,
    metres_per_unit: Option<f64>,
    trusted: bool,
    /// Legs in a row that did not go where they were pointed, or not at all.
    astray: usize,
    stuck: usize,
    moving: bool,
    map_open: bool,
    climbed: bool,
    /// The booster was clicked on and not yet off.
    boosted: bool,
}

type Next = Result<Option<String>, Exception>;

impl FlyTo {
    pub fn new(spot: &str, options: FlyOptions) -> Result<Self, Exception> {
        let found = spot_named(spot).ok_or_else(|| Exception::value(format!("spot_unknown: {spot}")))?;
        let core = Core::new("fly_to");
        core.update(vec![("spot", json!(spot)), ("target", json!(found.at))]);
        let started = (options.clock)();
        Ok(FlyTo { core, exrun: spot == "exrun_drones", spot: found, options, folder: None, shots: 0, started, at: None, attitude: None, turned_from: None,
                   turns: Vec::new(), leg: None, legs: 0, metres_per_unit: None, trusted: false, astray: 0, stuck: 0,
                   moving: false, map_open: false, climbed: found.climb.is_none(), boosted: false })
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

    fn end(&self, reason: &str, detail: Vec<(&str, Value)>) -> Option<String> {
        self.decide(reason, detail);
        self.core.update(vec![("state", json!("recorded")), ("reason", json!(reason)), ("position", json!(self.at)),
                              ("legs", json!(self.legs)), ("metres_per_unit", json!(self.metres_per_unit.map(|m| round_to(m, 1))))]);
        None
    }

    fn scale(&self) -> f64 {
        self.metres_per_unit.unwrap_or(SCALE_M)
    }

    /// The ship's coordinates off the map, read twice alike; the map is closed again after.
    fn read_map(&mut self, ship: &Arc<Ship>) -> Result<Option<Position>, Exception> {
        let mut found = None;
        // Never pressed over a map that shows. When its bar does not read in time, the second M closes it.
        for _ in 0..2 {
            if !shown(&ship.capture(30.0)?) {
                ship.press("M", Some("sector_map"))?;
            }
            self.map_open = true;
            let mut last = None;
            for _ in 0..8 {
                self.sleep(self.options.settle);
                let image = ship.capture(30.0)?;
                let read = coordinates(&image);
                if read.is_some() && read == last {
                    self.keep(&image, "map");
                    found = read;
                    break;
                }
                last = read;
            }
            if found.is_some() || ship.canceled() {
                break;
            }
        }
        for _ in 0..3 {
            let image = ship.capture(30.0)?;
            if !shown(&image) {
                self.map_open = false;
                break;
            }
            ship.press("M", Some("sector_map_close"))?;
            self.sleep(2.0 * self.options.settle);
        }
        if self.map_open {
            return Err(Exception::runtime("sector_map_left_open"));
        }
        Ok(found)
    }

    fn state_locate(&mut self, ship: &Arc<Ship>) -> Next {
        let Some(at) = self.read_map(ship)? else {
            let image = ship.capture(30.0)?;
            self.keep(&image, "map-unread");
            return Ok(if ship.canceled() { None } else { self.end("map_unread", vec![]) });
        };
        self.at = Some(at);
        if let Some((from, metres)) = self.leg.take() {
            let moved = minus(at, from);
            let units = length(moved);
            if units < 1.0 {
                self.attitude = None;
                self.stuck += 1;
                self.decide("no_movement", vec![("metres", json!(metres.round()))]);
                if self.stuck >= 2 {
                    return Ok(self.end("did_not_move", vec![]));
                }
            } else if !straight(metres, units) {
                // Something was rammed: where the ship moved is not where it points. A probe leg measures that anew.
                self.attitude = None;
                self.trusted = false;
                self.astray += 1;
                self.decide("rammed", vec![("units", json!(round_to(units, 1))), ("metres", json!(metres.round()))]);
                if self.astray >= 3 {
                    return Ok(self.end("steering_failed", vec![]));
                }
            } else {
                self.stuck = 0;
                let went = unit(moved);
                let off = self.attitude.map(|aimed| between(aimed.forward, went));
                if metres >= 0.8 * PROBE_M {
                    self.metres_per_unit = Some(metres / units);
                }
                if let Some(off) = off {
                    self.trusted = off <= TRUSTED;
                    self.astray = if self.trusted { 0 } else { self.astray + 1 };
                }
                // A first heading says nothing of the roll: level until a leg shows otherwise.
                let now = self.turned_from.map_or(Attitude::rolled(went, 0.0), |start| Attitude::seen(start, &self.turns, went));
                self.attitude = Some(now);
                let (yaw, pitch) = yaw_pitch(went);
                self.decide("moved", vec![("units", json!(round_to(units, 1))), ("metres", json!(metres.round())),
                                          ("off_degrees", json!(off.map(|o| round_to(o, 1)))),
                                          ("yaw", json!(round_to(yaw, 1))), ("pitch", json!(round_to(pitch, 1))),
                                          ("top", json!(now.up.map(|v| round_to(v, 2))))]);
                if self.astray >= 3 {
                    return Ok(self.end("steering_failed", vec![]));
                }
            }
        }
        (self.turned_from, self.turns) = (self.attitude, Vec::new());
        if let Some(height) = self.spot.climb.filter(|_| !self.climbed) {
            let near = (self.spot.at[0] - at[0]).hypot(self.spot.at[1] - at[1]) < CLIMB_SKIP;
            if at[2] >= height - CLIMB_SLACK || near {
                self.climbed = true;
                self.decide("climbed", vec![("height", json!(at[2])), ("skipped", json!(near))]);
            }
        }
        let units = length(minus(self.spot.at, at));
        self.decide("located", vec![("at", json!(at)), ("units_left", json!(round_to(units, 1)))]);
        // At the Exrun orbit a 400 m miss can put the whole centre beyond rocket range.
        // Read the distance to alpha directly in map units (about 75 m each), independently
        // of the last leg's speed estimate. Keep the normal arrival tolerance for other farms.
        let in_range = !self.exrun || (35.0..=39.5).contains(&length(at));
        if in_range && units * self.metres_per_unit.unwrap_or(SCALE_CAUTIOUS_M) <= ARRIVE_M {
            return Ok(match self.attitude {
                Some(_) => Some("face".into()),
                None if self.legs == 0 => self.end("at_spot", vec![]), // it was there already, as the user parked it
                None if self.legs < self.options.max_legs => Some("probe".into()), // rammed on the way in: a heading first, to face by
                None => self.end("at_spot", vec![]),
            });
        }
        if self.legs >= self.options.max_legs || self.clock() - self.started > self.options.max_seconds {
            return Ok(self.end("spot_not_reached", vec![("units_left", json!(round_to(units, 1)))]));
        }
        Ok(Some(if self.attitude.is_some() { "leg" } else { "probe" }.into()))
    }

    /// Straight ahead for a first heading; while something fills the way (the outpost, by the
    /// beacon), a turn to the right first.
    fn state_probe(&mut self, ship: &Arc<Ship>) -> Next {
        for _ in 0..6 {
            let image = ship.capture(30.0)?;
            let (cx, high) = (image.width() as i64 / 2, image.height() as i64 * 2 / 5);
            if clear_near(&image, cx, high, 0.05, ship.scale(ship.latest().as_deref())).is_some() || ship.canceled() {
                break;
            }
            self.keep(&image, "way-blocked");
            if self.turn(ship, &image, YAW_STEP, 0.0)?.is_none() {
                break;
            }
        }
        self.fly(ship, PROBE_M)
    }

    fn state_leg(&mut self, ship: &Arc<Ship>) -> Next {
        let (Some(at), Some(_)) = (self.at, self.attitude) else { return Ok(Some("locate".into())) };
        let goal = match self.spot.climb {
            Some(height) if !self.climbed => climb_goal(at, self.spot.at, height),
            _ => waypoint(at, self.spot.at, self.spot.around),
        };
        let way = minus(goal, at);
        let Some(left) = self.aim(ship, unit(way))? else { return Ok(None) };
        if ship.canceled() {
            return Ok(None);
        }
        if left > 60.0 {
            return Ok(self.end("steering_failed", vec![("degrees_left", json!(round_to(left, 1)))]));
        }
        // Off by `left` degrees the way passes nearest the goal after this much of it.
        let metres = length(way) * self.scale() * left.to_radians().cos();
        let metres = if self.trusted { metres } else { metres.min(UNSURE_LEG_M) };
        // A 4.8 km boosted leg carried the Fenrir 1 km past its perch. Take a fresh
        // map reading before the last kilometre and finish at normal speed.
        let metres = if self.exrun && self.climbed && metres >= BOOST_M {
            (metres * 0.78).min(metres - 800.0)
        } else { metres };
        self.decide("leg", vec![("goal", json!(goal.map(|v| round_to(v, 1)))), ("round", json!(goal != self.spot.at)),
                                ("metres", json!(metres.round())), ("degrees_left", json!(round_to(left, 1)))]);
        self.fly(ship, metres.max(150.0))
    }

    fn state_face(&mut self, ship: &Arc<Ship>) -> Next {
        let at = self.at.unwrap_or(self.spot.at);
        let Some(left) = self.aim(ship, unit(minus(self.spot.face, at)))? else { return Ok(None) };
        if ship.canceled() {
            return Ok(None);
        }
        if self.exrun && left > 15.0 {
            return Ok(self.end("steering_failed", vec![("degrees_left", json!(round_to(left, 1)))]));
        }
        if self.spot.nose_down {
            let image = ship.capture(30.0)?;
            self.turn(ship, &image, 0.0, -PITCH_DOWN)?;
        }
        let image = ship.capture(30.0)?;
        if self.stop_before_move(ship, &image) {
            return Ok(None);
        }
        self.keep(&image, "at-spot");
        Ok(self.end("at_spot", vec![("degrees_left", json!(round_to(left, 1)))]))
    }

    /// The booster, on or off: one click when it is not already so (it lights while on).
    fn boost(&mut self, ship: &Arc<Ship>, on: bool) -> Result<(), Exception> {
        let image = ship.capture(30.0)?;
        let scale = ship.scale(ship.latest().as_deref()).filter(|s| *s > 0.0).unwrap_or(image.height() as f64 / 1428.0);
        let lit = booster_lit(&image, scale);
        self.boosted = lit;
        if lit == on {
            return Ok(());
        }
        let (x, y) = (image.width() as f64 / 2.0 + BOOSTER.0 * scale, image.height() as f64 + BOOSTER.1 * scale);
        ship.click(x.round() as i64, y.round() as i64, "fly_to_booster", "left")?;
        self.boosted = on;
        self.decide(if on { "boosted" } else { "booster_off" }, vec![("x", json!(x.round())), ("y", json!(y.round()))]);
        Ok(())
    }

    /// Turn toward `to`, click by click; the degrees still missing.
    fn aim(&mut self, ship: &Arc<Ship>, to: Position) -> Result<Option<f64>, Exception> {
        let tolerance = if self.exrun && self.climbed { 5.0 } else { SMALL_TURN };
        for _ in 0..16 {
            let Some(now) = self.attitude else { break };
            if between(now.forward, to) < tolerance || ship.canceled() {
                break;
            }
            let (right, up) = now.way_to(to);
            let image = ship.capture(30.0)?;
            if self.stop_before_move(ship, &image) {
                return Ok(None);
            }
            if self.turn(ship, &image, right.clamp(-YAW_STEP, YAW_STEP), up.clamp(-PITCH_DOWN, PITCH_UP))?.is_none() {
                break;
            }
        }
        Ok(self.attitude.map(|now| between(now.forward, to)))
    }

    /// One right-click `right` and `up` degrees off the middle of the view, or on the nearest empty
    /// space; the attitude follows the point clicked. None without empty space there.
    fn turn(&mut self, ship: &Arc<Ship>, image: &RgbImage, right: f64, up: f64) -> Result<Option<()>, Exception> {
        let (cx, cy, focal) = (image.width() as f64 / 2.0, image.height() as f64 / 2.0, image.height() as f64 * FOCAL);
        let (x, y) = (cx + focal * right.to_radians().tan(), cy - focal * up.to_radians().tan());
        let Some((x, y)) = clear_near(image, x.round() as i64, y.round() as i64, 0.14, ship.scale(ship.latest().as_deref())) else {
            self.keep(image, "no-clear-space");
            self.decide("no_clear_space", vec![("right", json!(round_to(right, 1))), ("up", json!(round_to(up, 1)))]);
            return Ok(None);
        };
        let turned = (((x as f64 - cx) / focal).atan().to_degrees(), ((cy - y as f64) / focal).atan().to_degrees());
        let before = view_fingerprint(image);
        ship.click(x, y, "fly_to_turn", "right")?;
        let changed = settled(ship, before.as_deref(), &self.options.sleep, &self.options.clock)?;
        self.attitude = self.attitude.map(|now| now.clicked(turned.0, turned.1));
        self.turns.push(turned);
        self.decide("turned", vec![("right", json!(round_to(turned.0, 1))), ("up", json!(round_to(turned.1, 1))), ("seen", json!(changed))]);
        if !changed {
            // The Target camera holds on a selection (Auto-mine, live): C drops it. Whether the ship
            // turned shows on the map, after a short leg.
            if ship.card(ship.latest().as_deref()).get("present") == Some(&json!(true)) {
                ship.press("C", Some("fly_to_view_reset"))?;
                self.sleep(2.0 * self.options.settle);
            }
            self.trusted = false;
        }
        if self.speed(ship).is_some_and(|speed| speed > 0.0) {
            self.moving = true; // the click set the ship moving
            self.brake(ship)?;
        }
        Ok(Some(()))
    }

    fn speed(&self, ship: &Arc<Ship>) -> Option<f64> {
        Ship::field(ship.latest().as_deref(), "speed").and_then(|v| v.as_f64())
    }

    /// The way the hull ends a flight, or None.
    fn hurt(&self, ship: &Arc<Ship>) -> Option<&'static str> {
        let snapshot = ship.latest();
        if Ship::field(snapshot.as_deref(), "hull_current").and_then(|hull| hull.as_f64()) == Some(0.0) {
            return Some("destroyed");
        }
        ship.hull_lost(snapshot.as_deref()).then_some("hull_below_half")
    }

    // A moving patrol closed from over 3 km to missile range in seconds. Reserve room to
    // coast and charge a jump. The reader excludes HUD panels and crowded partial labels.
    fn patrol(&self, ship: &Arc<Ship>, image: &RgbImage) -> Option<Vec<i64>> {
        if !self.exrun { return None; }
        let scale = ship.scale(ship.latest().as_deref()).filter(|s| *s > 0.0).unwrap_or(image.height() as f64 / 1658.0);
        let mut ranges = (self.options.blue_ranges)(image, scale);
        ranges.retain(|d| (1..=4200).contains(d));
        // In transit, even one close contact can be the lead ship of a group arriving
        // from outside the camera view. A lone distant marker is often just a patrol.
        (ranges.len() >= 2 || (self.moving && ranges.iter().any(|&d| d <= 3200))).then_some(ranges)
    }

    // Check stationary turns too. In Exrun a ship can be lost between map readings.
    fn stop_before_move(&mut self, ship: &Arc<Ship>, image: &RgbImage) -> bool {
        if !self.exrun { return false; }
        if let Some(cause) = self.hurt(ship) {
            self.end(cause, vec![]);
            return true;
        }
        if let Some(ranges) = self.patrol(ship, image) {
            self.keep(image, "patrol");
            self.end("colonials_nearby", vec![("distances", json!(ranges))]);
            return true;
        }
        false
    }

    /// Full throttle until the coast after PageDown ends `metres` on, then the map again.
    fn fly(&mut self, ship: &Arc<Ship>, mut metres: f64) -> Next {
        let Some(from) = self.at else { return Ok(Some("locate".into())) };
        // Live 2026-12-23 in Hatir, 10 s after a dashboard start: the HUD's scale was not measured
        // yet, and the ship flew 40 s at 30 m/s with no speed read. Unread, the throttle stays off.
        let asked = self.clock();
        let mut speed = self.speed(ship);
        let mut adjusted = false;
        while speed.is_none() && !ship.canceled() {
            if self.clock() - asked > SPEED_WAIT {
                ship.press("PageDown", Some("fly_to_brake"))?; // a turn's click may have set it moving
                return Ok(self.end("speed_unread", vec![]));
            }
            // Exrun from Tiche, inc-0be5ca8c: a bright asteroid masked the speed digits.
            // Only after a confirmed stop on the previous leg, pitch up once and take
            // a short heading check instead of committing to the previous long course.
            if self.exrun && !adjusted && self.legs > 0 && !self.moving && !self.boosted
                && self.clock() - asked >= 3.0 {
                adjusted = true;
                ship.press("PageDown", Some("fly_to_brake"))?;
                let image = ship.capture(30.0)?;
                if self.stop_before_move(ship, &image) {
                    return Ok(None);
                }
                self.keep(&image, "speed-unread");
                if self.turn(ship, &image, 0.0, 9.0)?.is_some() {
                    metres = metres.min(PROBE_M);
                    self.decide("speed_view_adjusted", vec![("metres", json!(metres))]);
                }
            }
            self.sleep(0.5);
            speed = self.speed(ship);
            if adjusted && speed.is_some_and(|v| v > 0.0) {
                self.moving = true;
                if self.brake(ship)?.is_none() {
                    return Ok(self.end("stop_not_observed", vec![]));
                }
                speed = self.speed(ship);
            }
        }
        if ship.canceled() {
            return Ok(None);
        }
        if self.exrun && self.stop_before_move(ship, &ship.capture(30.0)?) {
            return Ok(None);
        }
        self.legs += 1;
        self.moving = true;
        ship.press("PageUp", Some("fly_to_throttle"))?;
        if metres >= BOOST_M {
            self.boost(ship, true)?;
        }
        let start = self.clock();
        let (mut pressed, mut presses, mut now) = (start, 1, start);
        let mut scan_at = start + 1.0;
        let mut travelled = 0.0;
        while !ship.canceled() {
            self.sleep(0.5);
            let (then, read) = (now, self.speed(ship));
            now = self.clock();
            speed = read.or(speed); // unread for a while over a bright body: the last one holds
            travelled += speed.unwrap_or(0.0) * (now - then);
            self.publish(Some("flying"), vec![("travelled_m", json!(round_to(travelled, 0))), ("leg_m", json!(round_to(metres, 0)))]);
            if let Some(cause) = self.hurt(ship) {
                self.brake(ship)?;
                return Ok(self.end(cause, vec![]));
            }
            if self.exrun && now >= scan_at {
                scan_at = now + 1.0;
                let image = ship.capture(30.0)?;
                if let Some(ranges) = self.patrol(ship, &image) {
                    // Live Exrun 2026-12-29: the 16 s coast consumed most of the time
                    // available to charge FTL. Hand over as soon as we see deceleration.
                    self.begin_braking(ship)?;
                    let initial = self.speed(ship).unwrap_or(speed.unwrap_or(0.0));
                    let mut slowing = false;
                    for _ in 0..4 {
                        if ship.canceled() { return Ok(None); }
                        self.sleep(0.5);
                        if self.speed(ship).is_some_and(|v| v == 0.0 || v + 0.5 < initial) {
                            slowing = true;
                            break;
                        }
                    }
                    // A missing speed reading or a missed brake still gets the normal
                    // stop check. Cleanup repeats PageDown if we are still coasting.
                    let safe = slowing || self.brake(ship)?.is_some();
                    self.keep(&image, "patrol");
                    return Ok(self.end(if safe { "colonials_nearby" } else { "stop_not_observed" },
                                       vec![("distances", json!(ranges))]));
                }
            }
            let v = speed.unwrap_or(0.0);
            if travelled + v * v / (2.0 * BRAKE) >= metres || now - start > metres / 8.0 + 60.0 {
                break;
            }
            if v < 1.0 && now - pressed > 5.0 {
                if presses >= 3 {
                    self.brake(ship)?;
                    return Ok(self.end("no_headway", vec![]));
                }
                ship.press("PageUp", Some("fly_to_throttle"))?;
                (pressed, presses) = (now, presses + 1);
            }
        }
        let Some(coast) = self.brake(ship)? else {
            return Ok(if ship.canceled() { None } else { self.end("stop_not_observed", vec![]) });
        };
        self.leg = Some((from, travelled + coast));
        Ok(Some("locate".into()))
    }

    fn begin_braking(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        ship.press("PageDown", Some("fly_to_brake"))?;
        // Live 2026-12-23 in Gemino: boosted to 63 m/s, the ship held it through a minute of PageDown
        // until the booster was clicked off (in Spectris PageDown alone had stopped it).
        if self.boosted {
            self.boost(ship, false)?;
        }
        Ok(())
    }

    /// PageDown until the speed reads zero twice; the metres coasted, or None when no stop showed.
    fn brake(&mut self, ship: &Arc<Ship>) -> Result<Option<f64>, Exception> {
        self.begin_braking(ship)?;
        let start = self.clock();
        let (mut pressed, mut now) = (start, start);
        let (mut coasted, mut speed, mut zeros, mut seen) = (0.0, 0.0, 0, f64::MIN);
        while now - start < 60.0 && !ship.canceled() {
            self.sleep(0.5);
            let then = now;
            now = self.clock();
            let snapshot = ship.latest();
            let read = Ship::field(snapshot.as_deref(), "speed").and_then(|v| v.as_f64());
            speed = read.unwrap_or(speed);
            coasted += speed * (now - then);
            let at = snapshot.as_ref().map_or(f64::MIN, |s| s.acquired_at);
            if read.is_some() && at > seen {
                zeros = if read == Some(0.0) { zeros + 1 } else { 0 };
                seen = at;
            }
            if zeros >= 2 {
                self.moving = false;
                self.boosted = false;
                return Ok(Some(coasted));
            }

            if now - pressed >= 4.0 {
                ship.press("PageDown", Some("fly_to_brake"))?; // live 2026-12-10: one was not enough after a ram
                pressed = now;
            }
        }
        Ok(None)
    }
}

impl Program for FlyTo {
    fn core(&self) -> &Core {
        &self.core
    }

    fn initial(&self) -> &'static str {
        "locate"
    }

    /// The map hides the HUD.
    fn hud_watch(&self) -> bool {
        false
    }

    fn loop_fields(&self) -> Map<String, Value> {
        [("target", json!(self.spot.at)), ("at", json!(self.at)), ("legs", json!(self.legs))]
            .into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    fn begin(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        // Both pass a stop: the brake, and the M that closes the map.
        ship.add_cleanup_key("PageDown");
        ship.add_cleanup_key("M");
        Ok(())
    }

    fn cleanup(&mut self, ship: &Arc<Ship>) -> Result<(), Exception> {
        if self.moving {
            ship.press("PageDown", Some("fly_to_brake"))?;
        }
        if self.boosted {
            // Off, so a stop mid-leg does not leave the ship boosting away. A click may be refused
            // after a stop (only cleanup keys pass); the PageDown above still went.
            let _ = self.boost(ship, false);
        }
        // Looked at first: another M would open a closed map.
        if self.map_open && shown(&ship.capture(5.0)?) {
            ship.press("M", Some("sector_map_close"))?;
        }
        Ok(())
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Next {
        match name {
            "locate" => self.state_locate(ship),
            "probe" => self.state_probe(ship),
            "leg" => self.state_leg(ship),
            "face" => self.state_face(ship),
            other => Err(Exception::new("AttributeError", format!("'FlyTo' object has no attribute 'state_{other}'"))),
        }
    }
}

/// Whether the booster button is lit.
fn booster_lit(image: &RgbImage, scale: f64) -> bool {
    let (cx, h) = (image.width() as f64 / 2.0, image.height() as f64);
    let (x0, y0, x1, y1) = BOOSTER_FACE;
    let clamp = |v: f64, most: u32| (v.round().max(0.0) as u32).min(most.saturating_sub(1));
    let (left, right) = (clamp(cx + x0 * scale, image.width()), clamp(cx + x1 * scale, image.width()));
    let (top, bottom) = (clamp(h + y0 * scale, image.height()), clamp(h + y1 * scale, image.height()));
    let (mut sum, mut count) = (0.0, 0.0);
    for y in top..=bottom {
        for x in left..=right {
            let p = image.get_pixel(x, y);
            sum += p[0].min(p[1]).min(p[2]) as f64;
            count += 1.0;
        }
    }
    count > 0.0 && sum / count > BOOSTER_LIT
}

pub fn run_fly_to(output: &Path, spot: &str, fly: FlyOptions, mut options: RunOptions) -> Result<Map<String, Value>, Exception> {
    let mut program = FlyTo::new(spot, fly)?;
    let folder = output.join("frames");
    std::fs::create_dir_all(&folder).map_err(|e| Exception::new("OSError", e.to_string()))?;
    program.folder = Some(folder);
    options.guard = Some(Arc::new(|_record| true));
    run_program(&mut program, output, options)
}
