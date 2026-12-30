//! Fly to the Gemino farm spot (the user, 2026-12-22: 85.8, 56.1, 0.0, within 400 m) in a simulated
//! ship: M shows its coordinates in the game's font, a right-click turns it to the point clicked and
//! leaves it the roll the turn gave it (as the game does, live 2026-12-24), PageUp and PageDown move the throttle, and it speeds up and coasts like the line ships.

#[path = "support/key_dispatcher.rs"]
mod support;

use bsgo::exception::Exception;
use bsgo::fixtures;
use bsgo::fly_to::{Attitude, FlyOptions, run_fly_to, spot_named, straight, waypoint};
use bsgo::pil::{self, Filter};
use bsgo::program::RunOptions;
use bsgo::ship::Dispatcher;
use bsgo::visible_scan_vision::clear_near;
use image::{Rgb, RgbImage};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use support::{KeyDispatcher, Scratch, snapshot};

const UNIT: f64 = 70.0; // metres

struct Space {
    now: f64,
    turned: f64,
    travelled: f64,
    boost_speed_read: f64,
    hidden_speed: Option<std::ops::Range<f64>>,
    journal: String,
    at: [f64; 3],
    attitude: Attitude,
    toward: [f64; 3],
    speed: f64,
    throttle: bool,
    booster: bool,
    map: bool,
    keys_seen: usize,
    path: Vec<[f64; 3]>,
    /// Degrees turned per degree clicked: the view's real angles are not measured exactly.
    gain: f64,
    /// Clicks and throttle do nothing, the map never shows, the hull falls to this after 60 s.
    dead_controls: bool,
    no_map: bool,
    hull_after: Option<i64>,
    /// Rammed once this many units along: held there for 10 s at speed, and spun to this heading.
    rams: Option<(f64, f64)>,
    held_until: f64,
    digits: RgbImage,
}

impl Space {
    fn new(at: [f64; 3], yaw: f64) -> Space {
        let forward = pointing(yaw, 0.0);
        Space { now: 0.0, at, attitude: Attitude::rolled(forward, 0.0), toward: forward, speed: 0.0, throttle: false, booster: false, map: false, keys_seen: 0, path: vec![at],
                turned: 0.0, travelled: 0.0, boost_speed_read: 1.0, hidden_speed: None, journal: String::new(), gain: 1.0, dead_controls: false, no_map: false, hull_after: None, rams: None, held_until: 0.0,
                digits: fixtures::image("dashboard/assets/data/system-map/digits.png") }
    }

    fn pass(&mut self, seconds: f64) {
        let mut left = seconds;
        while left > 0.0 {
            let dt = left.min(0.1);
            left -= dt;
            self.now += dt;
            let (from, to) = (self.attitude.forward, self.toward);
            let left = degrees_between(from, to).to_radians();
            if left > 1e-6 {
                let part = ((15.0 * dt).to_radians() / left).min(1.0);
                self.turned += (left * part).to_degrees();
                let (keep, take) = (((1.0 - part) * left).sin() / left.sin(), (part * left).sin() / left.sin());
                self.attitude = self.attitude.toward([0, 1, 2].map(|i| from[i] * keep + to[i] * take));
            }
            let target = if self.booster { 63.0 } else if self.throttle { 36.0 } else { 0.0 };
            self.speed += (target - self.speed).clamp(-2.75 * dt, 2.75 * dt);
            if let Some((_, yaw)) = self.rams.filter(|(units, _)| self.travelled >= *units) {
                self.toward = pointing(yaw, 0.0);
                self.attitude = self.attitude.toward(self.toward);
                (self.rams, self.held_until) = (None, self.now + 10.0);
            }
            if self.now < self.held_until {
                continue;
            }
            self.travelled += self.speed * dt / UNIT;
            for (axis, part) in self.attitude.forward.into_iter().enumerate() {
                self.at[axis] += part * self.speed * dt / UNIT;
            }
        }
        self.path.push(self.at);
    }

    fn click(&mut self, (x, y): (i64, i64)) {
        if !self.dead_controls {
            // At 2560 x 1440 the booster is beside the radar. Toggling it does not steer.
            if (1450..=1540).contains(&x) && (1240..=1280).contains(&y) {
                self.booster = !self.booster;
                return;
            }
            let focal = 1440.0 * 0.866;
            self.toward = self.attitude.clicked(self.gain * ((x as f64 - 1280.0) / focal).atan().to_degrees(),
                                                self.gain * ((720.0 - y as f64) / focal).atan().to_degrees()).forward;
        }
    }

    fn press(&mut self, keys: &[String]) {
        for key in &keys[self.keys_seen..] {
            match key.as_str() {
                "M" => self.map = !self.map && !self.no_map,
                "PageUp" => self.throttle = !self.dead_controls,
                "PageDown" => self.throttle = false,
                _ => {}
            }
        }
        self.keys_seen = keys.len();
    }

    fn frame(&mut self, keys: &[String]) -> RgbImage {
        self.press(keys);
        // Vary the sky as the view turns. Adding yaw and pitch made diagonal turns
        // look stationary halfway through, so the next click interrupted the turn.
        let grey = 2 + 14 * ((self.turned / 6.0).round() as u64 % 3) as u8;
        let mut frame = RgbImage::from_pixel(2560, 1440, Rgb([grey; 3]));
        if self.booster {
            pil::paste(&mut frame, &RgbImage::from_pixel(90, 40, Rgb([255; 3])), 1450, 1240);
        }
        if self.map {
            let text = format!("{:.1}, {:.1}, {:.1}", self.at[0], self.at[1], self.at[2]);
            let mut x = 1130;
            for c in text.chars() {
                match c {
                    '0'..='9' => {
                        let cell = pil::crop(&self.digits, (c as i64 - 48) * 60, 0, (c as i64 - 48) * 60 + 60, 100);
                        pil::paste(&mut frame, &pil::resize_rgb(&cell, 24, 40, Filter::Bilinear), x, 1360);
                        x += 24;
                    }
                    ' ' => x += 8,
                    _ => {
                        let (wide, tall, y) = match c { '-' => (9, 3, 1377), ',' => (3, 7, 1387), _ => (3, 3, 1387) };
                        pil::paste(&mut frame, &RgbImage::from_pixel(wide, tall, Rgb([232; 3])), x + 2, y);
                        x += wide as i64 + 4;
                    }
                }
            }
        }
        frame
    }
}

fn pointing(yaw: f64, pitch: f64) -> [f64; 3] {
    let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
    [pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), pitch.sin()]
}

fn yaw_pitch(v: [f64; 3]) -> (f64, f64) {
    (v[1].atan2(v[0]).to_degrees(), v[2].atan2(v[0].hypot(v[1])).to_degrees())
}

fn degrees_between(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0).acos().to_degrees()
}

fn fly(space: Space) -> (Map<String, Value>, Space, Vec<String>) {
    fly_to(space, "gemino_farm")
}

fn fly_to(space: Space, spot: &str) -> (Map<String, Value>, Space, Vec<String>) {
    fly_with_contacts(space, spot, &[])
}

fn fly_with_contacts(space: Space, spot: &str, patrol: &'static [i64]) -> (Map<String, Value>, Space, Vec<String>) {
    let scratch = Scratch::new("fly-to");
    let space = Arc::new(Mutex::new(space));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let (clicked, pressed) = (space.clone(), keys.clone());
    let factory = Box::new(move |backend, _run| {
        let on_click: support::OnClick = Arc::new(move |point| clicked.lock().unwrap().click(point));
        Ok(KeyDispatcher::new(backend, Some(on_click), pressed) as Arc<dyn Dispatcher>)
    });
    let (framed, seen) = (space.clone(), keys.clone());
    let frame = Arc::new(move || -> Result<RgbImage, Exception> {
        let keys = seen.lock().unwrap().clone();
        Ok(framed.lock().unwrap().frame(&keys))
    });
    let (observed, seen) = (space.clone(), keys.clone());
    let observe = Arc::new(move || {
        let keys = seen.lock().unwrap().clone();
        let mut space = observed.lock().unwrap();
        space.press(&keys);
        let hull = space.hull_after.filter(|_| space.now > 60.0).unwrap_or(4719);
        let mut row = snapshot(Some(hull), Some(4719));
        let measured = if space.booster && space.at[2] >= 33.0 { space.speed * space.boost_speed_read } else { space.speed };
        let speed = bsgo::state::FieldValue::new(json!((measured * 10.0).round() / 10.0), row.acquired_at).unwrap();
        if space.hidden_speed.as_ref().is_some_and(|angles| angles.contains(&space.turned)) {
            row.fields.shift_remove("speed");
        } else {
            row.fields.insert("speed".into(), speed);
        }
        Ok(Some(Arc::new(row)))
    });
    let mut options = RunOptions::new(factory, observe, frame, "test", (2560, 1440), scratch.0.join("cancel"));
    options.scope = "synthetic".into();
    let (slept, timed) = (space.clone(), space.clone());
    let watched = space.clone();
    let flight = FlyOptions { blue_ranges: Arc::new(move |_, _| {
                                  let s = watched.lock().unwrap();
                                  if !patrol.is_empty() && s.at[2] > 12.0 && s.speed > 60.0 { patrol.to_vec() }
                                  else { vec![3800, 7500] }
                              }),
                              sleep: Arc::new(move |seconds| slept.lock().unwrap().pass(seconds)),
                              clock: Arc::new(move || timed.lock().unwrap().now), ..FlyOptions::default() };
    let result = run_fly_to(&scratch.0.join("run"), spot, flight, options).unwrap();
    // The HUD lists only the last twelve decisions. Earlier collisions and climbs are in the journal.
    let path = scratch.0.join("run/fly_to/timeline.jsonl");
    let mut end = space.lock().unwrap();
    end.journal = std::fs::read_to_string(path).unwrap();
    let ended = std::mem::replace(&mut *end, Space::new([0.0; 3], 0.0));
    let keys = keys.lock().unwrap().clone();
    (result, ended, keys)
}

fn metres_off(at: [f64; 3]) -> f64 {
    let spot = spot_named("gemino_farm").unwrap().at;
    (0..3).map(|i| (at[i] - spot[i]).powi(2)).sum::<f64>().sqrt() * UNIT
}

fn kinds(result: &Map<String, Value>) -> String {
    result["loop"]["decisions"].as_array().unwrap().iter().map(|d| format!("{d}\n")).collect()
}

fn arrives(space: Space) -> (Space, String) {
    let (result, end, _) = fly(space);
    assert_eq!(result["reason"], "at_spot", "{}", kinds(&result));
    assert!(metres_off(end.at) <= 400.0, "{} m off\n{}", metres_off(end.at), kinds(&result));
    assert!(end.speed == 0.0 && !end.map, "stopped, the map closed");
    (end, kinds(&result))
}

#[test]
fn exrun_clears_a_bright_rock_from_the_speed_readout_without_flying_blind() {
    let start = || Space::new([119.3, -102.9, -1.0], 140.0);
    let (result, end, _) = fly_to(Space { hidden_speed: Some(31.0..40.0), ..start() }, "exrun_drones");
    assert_eq!(result["reason"], "at_spot", "{}", end.journal);
    assert!(end.journal.contains("speed_view_adjusted"));
    assert!(end.speed == 0.0 && !end.throttle && !end.booster);

    let (result, end, keys) = fly_to(Space { hidden_speed: Some(31.0..360.0), ..start() }, "exrun_drones");
    assert_eq!(result["reason"], "speed_unread", "{}", end.journal);
    assert_eq!(keys.iter().filter(|key| *key == "PageUp").count(), 1, "only the initial probe");
    assert!(!end.throttle && !end.booster);
}

#[test]
fn the_exrun_patrol_reader_uses_blue_distances_on_a_real_hud() {
    let mut image = fixtures::image("tools/offline-bot/tests/fixtures/hud_scale/oct29-4k-hostile-player-449.png");
    let read = FlyOptions::default().blue_ranges;
    assert_eq!(read(&image, 1.2972), [449]);
    let second = pil::crop(&image, 2470, 1262, 2570, 1306);
    pil::paste(&mut image, &second, 1400, 1500);
    assert_eq!(read(&image, 1.2972), [449, 449]);
}

#[test]
fn exrun_brakes_short_when_the_boosted_run_covers_more_than_the_speed_reading() {
    // 2nd run from Tartalon: 4,577 m integrated, 77 units moved at about 75 m/unit.
    let start = Space { boost_speed_read: 0.79, ..Space::new([116.4, -61.6, -1.1], 141.1) };
    let (result, end, _) = fly_to(start, "exrun_drones");
    assert_eq!(result["reason"], "at_spot", "{}", end.journal);
    assert!(end.path.iter().all(|p| p[0].hypot(p[1]) > 10.0), "{}", end.journal);
    assert!(end.speed == 0.0 && !end.booster && !end.throttle);
    assert!((35.0..=39.5).contains(&end.at[0].hypot(end.at[1]).hypot(end.at[2])));
}

#[test]
fn exrun_hands_off_the_return_jump_while_the_fenrir_coasts_with_boost_and_throttle_off() {
    for ranges in [&[1625, 3002][..], &[3200], &[3850, 4120]] {
        let (result, mut end, keys) = fly_with_contacts(Space::new([117.0, -41.1, -2.3], 145.0), "exrun_drones", ranges);
        assert_eq!(result["reason"], "colonials_nearby", "{}", end.journal);
        assert!(end.speed > 50.0 && end.speed < 63.0, "start charging as soon as braking is observed, speed {}", end.speed);
        assert!(!end.throttle && !end.booster && !end.map);
        assert_eq!(keys.last().unwrap(), "PageDown");
        end.pass(30.0);
        assert_eq!(end.speed, 0.0, "the ship still stops if the jump fails");
        assert!(end.at[0].hypot(end.at[1]) > 35.0);
    }
}

#[test]
fn exrun_climbs_before_the_inner_belt_and_faces_the_drone_orbit() {
    // Entries from Muninn and Tartalon, the Cylon beacon and an approach from the south.
    for (start, yaw) in [([108.7, -113.3, 0.0], 130.0), ([113.3, -43.5, 1.1], 144.9), ([116.4, -61.6, -1.1], 141.1),
                         ([88.7, -31.8, -3.5], 155.0), ([0.0, -150.0, 0.0], 90.0), ([117.0, -41.1, -2.3], 145.0)] {
        let (result, end, _) = fly_to(Space::new(start, yaw), "exrun_drones");
        let log = kinds(&result);
        assert_eq!(result["reason"], "at_spot", "{log}");
        assert!(end.speed == 0.0 && !end.map && !end.booster && !end.throttle, "{log}");
        assert!(end.path.iter().filter(|p| p[0].hypot(p[1]) < 35.0).all(|p| p[2] > 25.0), "{log}");
        let distance = end.at[0].hypot(end.at[1]).hypot(end.at[2]);
        assert!((2500.0..=3000.0).contains(&(distance * 75.0)), "{log}");
        assert!(degrees_between(end.attitude.forward, end.at.map(|x| -x / distance)) < 16.0, "{log}");
    }
}

#[test]
fn from_across_the_sector_it_stops_within_400_m_and_flies_round_the_hostile_centre() {
    let (end, log) = arrives(Space::new([-70.0, -60.0, 8.0], 200.0));
    let nearest = end.path.iter().map(|p| p[0].hypot(p[1])).fold(f64::MAX, f64::min);
    assert!(nearest >= 43.0, "{nearest} units from the centre");
    // Then it faces the near planetoid (73, -22).
    let bearing = (-22.0 - end.at[1]).atan2(73.0 - end.at[0]).to_degrees();
    let off = (yaw_pitch(end.attitude.forward).0 - bearing + 180.0).rem_euclid(360.0) - 180.0;
    assert!(off.abs() <= 15.0, "{off} degrees off the planetoid\n{log}");
}

#[test]
fn a_ship_that_turns_less_than_asked_still_arrives() {
    arrives(Space { gain: 0.75, ..Space::new([60.0, -90.0, 12.0], 90.0) });
}

#[test]
fn a_ship_that_turns_more_than_asked_still_arrives() {
    arrives(Space { gain: 1.25, ..Space::new([100.0, 0.0, -10.0], -45.0) });
}

#[test]
fn a_ship_that_starts_upside_down_or_on_its_side_still_arrives() {
    for roll in [90.0, 180.0, 270.0] {
        let level = Space::new([100.0, 0.0, -30.0], -45.0);
        arrives(Space { attitude: Attitude::rolled(level.toward, roll), ..level });
    }
}

/// Live 2026-12-24 in Gemino (inc-7b27e532): the first leg rammed a capital ship and spun; its
/// displacement was taken for the heading and the flight ended steering_failed.
#[test]
fn a_ship_that_rams_something_measures_its_heading_anew_and_arrives() {
    assert!(!straight(837.0, 5.1) && !straight(1322.0, 11.5), "the live legs that were not straight");
    assert!(straight(266.0, 3.6) && straight(654.0, 8.6) && straight(5374.0, 72.0), "live legs that were");
    // Hit partway through the 700 m heading check, before the long boosted leg.
    let (end, _) = arrives(Space { rams: Some((8.0, -125.0)), ..Space::new([100.0, 0.0, -10.0], -45.0) });
    assert!(end.journal.contains("\"rammed\""), "{}", end.journal);
}

/// Off the map 2026-12-24: from where the ship arrives, the way to the Gemino spot leads between the
/// stations and the capital ship by the beacon, not through them.
#[test]
fn the_way_from_the_gemino_beacon_keeps_clear_of_the_stations() {
    let spot = spot_named("gemino_farm").unwrap();
    let parked = [(44.3, 67.1), (76.7, 59.0), (56.3, 46.8), (64.5, 79.3), (60.5, 63.2)];
    for start in [[51.2, 60.4, 1.0], [51.7, 58.1, -1.2], [51.1, 61.7, -1.2]] {
        let mut at: [f64; 3] = start;
        for _ in 0..400 {
            let to = waypoint(at, spot.at, spot.around);
            let left = (0..3).map(|i| (to[i] - at[i]).powi(2)).sum::<f64>().sqrt();
            if left < 0.1 {
                break;
            }
            at = [0, 1, 2].map(|i| at[i] + (to[i] - at[i]) * (0.5 / left).min(1.0));
            for (x, y) in parked {
                assert!((at[0] - x).hypot(at[1] - y) >= 6.0, "{at:?} is at {x}, {y}");
            }
        }
        assert!(metres_off(at) <= 100.0, "{at:?}");
    }
}

/// Live 2026-12-24 in Hatir, arriving from Calibaan: the straight leg to the mining spot rammed the
/// planetoid the farm faces. From the places the map read, the way keeps clear of it.
#[test]
fn the_way_to_the_hatir_spot_keeps_clear_of_the_planetoid() {
    let spot = spot_named("hatir_mining").unwrap();
    for start in [[100.9, 35.1, 13.2], [97.9, 25.3, 11.9], [145.5, 6.9, 34.2]] {
        let mut at: [f64; 3] = start;
        for _ in 0..600 {
            let to = waypoint(at, spot.at, spot.around);
            let left = (0..3).map(|i| (to[i] - at[i]).powi(2)).sum::<f64>().sqrt();
            if left < 0.1 {
                break;
            }
            at = [0, 1, 2].map(|i| at[i] + (to[i] - at[i]) * (0.5 / left).min(1.0));
            assert!((at[0] - 74.3).hypot(at[1] + 12.2) >= 14.0, "{at:?} from {start:?} is at the planetoid");
        }
        let off = (0..3).map(|i| (at[i] - spot.at[i]).powi(2)).sum::<f64>().sqrt();
        assert!(off < 1.0, "{at:?} from {start:?}");
    }
}

/// Live 2026-12-24 in Spectris, the two flights that ended steering_failed: from the first heading,
/// each leg's turns (degrees right, up) and where the map showed the ship went (yaw, pitch).
#[test]
fn the_failed_spectris_flights_are_explained_by_the_roll_the_ship_kept() {
    let legs: [(&[(f64, f64)], (f64, f64)); 6] = [
        (&[(-28.0, 20.0), (-28.0, 20.0), (-28.0, 20.0), (-28.0, 20.0), (-24.2, 10.0)], (24.2, 4.6)),
        (&[(24.2, 20.0), (0.0, 20.0), (0.0, 20.0), (0.0, 20.0)], (108.9, 34.7)),
        (&[(28.0, 20.0), (28.0, 20.0), (28.0, 15.3), (24.9, 0.0)], (-104.4, 16.5)),
        (&[(1.4, 19.3)], (-108.2, -4.0)),
        (&[(-2.7, 20.0), (0.0, 19.0)], (-123.9, -41.2)),
        (&[(-20.6, 20.0), (1.1, 20.0), (-1.4, 19.6), (0.3, 20.0)], (101.3, -46.3)),
    ];
    let mut attitude = Attitude::rolled(pointing(-136.2, 0.0), 0.0);
    for (turns, (yaw, pitch)) in legs {
        let went = pointing(yaw, pitch);
        let aimed = turns.iter().fold(attitude, |now, &(right, up)| now.clicked(right, up));
        let off = degrees_between(aimed.forward, went);
        assert!(off <= 5.0, "{off} degrees off toward {yaw}, {pitch}");
        attitude = Attitude::seen(attitude, turns, went);
    }
    // The second flight alone starts out believing the ship level; its first leg shows the roll.
    let start = Attitude::rolled(pointing(-104.5, 15.7), 0.0);
    let found = Attitude::seen(start, legs[3].0, pointing(-108.2, -4.0));
    let next = legs[4].0.iter().fold(found, |now, &(right, up)| now.clicked(right, up));
    let off = degrees_between(next.forward, pointing(-123.9, -41.2));
    assert!(off <= 20.0, "{off} degrees off after the roll was found");
}

/// Live 2026-12-24 in Spectris, 4K at a HUD of 1.5124: this click, 28 degrees left and 10.8 down, fell
/// on the chat panel (right edge 1006 with its icons, first line at 1356) and turned nothing.
#[test]
fn a_turn_down_left_is_clicked_beside_the_chat_panel() {
    let sky = RgbImage::from_pixel(3840, 2160, Rgb([6; 3]));
    let (x, y) = clear_near(&sky, 926, 1437, 0.14, Some(1.5124)).unwrap();
    assert!(x > 1006 || y < 1356, "{x}, {y} is on the chat");
    assert!((x - 926).abs() <= 302 && (y - 1437).abs() <= 302, "{x}, {y} is another turn");
}

#[test]
fn from_the_near_side_it_arrives_past_the_planetoid_there() {
    arrives(Space::new([20.0, 105.0, 0.0], 0.0));
}

#[test]
fn already_at_the_spot_it_only_looks_at_the_map() {
    let (result, end, keys) = fly(Space::new([88.0, 53.0, 0.5], 0.0));
    assert_eq!(result["reason"], "at_spot");
    assert_eq!(keys, ["M", "M"]);
    assert!(!end.map);
}

#[test]
fn what_goes_wrong_ends_with_its_cause_and_the_ship_braked() {
    let far = || Space::new([-70.0, -60.0, 0.0], 0.0);
    for (space, reason) in [(Space { no_map: true, ..far() }, "map_unread"), (Space { dead_controls: true, ..far() }, "no_headway"),
                            (Space { hull_after: Some(0), ..far() }, "destroyed"), (Space { hull_after: Some(1000), ..far() }, "hull_below_half")] {
        let (result, end, _) = fly(space);
        assert_eq!(result["reason"], reason, "{}", kinds(&result));
        assert!(!end.throttle && !end.map, "{reason}");
    }
}

#[test]
fn the_way_goes_round_a_body_only_when_it_is_in_the_way() {
    let around = [(0.0, 0.0, 45.0)];
    assert_eq!(waypoint([-80.0, 60.0, 0.0], [80.0, 60.0, 0.0], &around), [80.0, 60.0, 0.0]);
    let beside = waypoint([-80.0, 10.0, 0.0], [80.0, 10.0, 5.0], &around);
    assert_eq!(beside, [0.0, 57.0, 5.0], "on the side it passes already");
    assert_eq!(waypoint([80.0, 0.0, 0.0], [90.0, 60.0, 0.0], &around), [90.0, 60.0, 0.0], "the body is behind");
}
