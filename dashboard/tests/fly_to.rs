//! Fly to the Gemino farm spot (the user, 2026-12-22: 85.8, 56.1, 0.0, within 400 m) in a simulated
//! ship: M shows its coordinates in the game's font, a right-click turns it to the point clicked,
//! PageUp and PageDown move the throttle, and it speeds up and coasts like the line ships.

#[path = "support/key_dispatcher.rs"]
mod support;

use bsgo::exception::Exception;
use bsgo::fixtures;
use bsgo::fly_to::{FlyOptions, run_fly_to, spot_named, waypoint};
use bsgo::pil::{self, Filter};
use bsgo::program::RunOptions;
use bsgo::ship::Dispatcher;
use image::{Rgb, RgbImage};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use support::{KeyDispatcher, Scratch, snapshot};

const UNIT: f64 = 70.0; // metres

struct Space {
    now: f64,
    at: [f64; 3],
    yaw: f64,
    pitch: f64,
    toward: (f64, f64),
    speed: f64,
    throttle: bool,
    map: bool,
    keys_seen: usize,
    path: Vec<[f64; 3]>,
    /// Degrees turned per degree clicked: the view's real angles are not measured exactly.
    gain: f64,
    /// Clicks and throttle do nothing, the map never shows, the hull falls to this after 60 s.
    dead_controls: bool,
    no_map: bool,
    hull_after: Option<i64>,
    digits: RgbImage,
}

impl Space {
    fn new(at: [f64; 3], yaw: f64) -> Space {
        Space { now: 0.0, at, yaw, pitch: 0.0, toward: (yaw, 0.0), speed: 0.0, throttle: false, map: false, keys_seen: 0, path: vec![at],
                gain: 1.0, dead_controls: false, no_map: false, hull_after: None,
                digits: fixtures::image("dashboard/assets/data/system-map/digits.png") }
    }

    fn pass(&mut self, seconds: f64) {
        let mut left = seconds;
        while left > 0.0 {
            let dt = left.min(0.1);
            left -= dt;
            self.now += dt;
            let step = 15.0 * dt;
            let yaw = (self.toward.0 - self.yaw + 180.0).rem_euclid(360.0) - 180.0;
            self.yaw += yaw.clamp(-step, step);
            self.pitch += (self.toward.1 - self.pitch).clamp(-step, step);
            self.speed = (self.speed + if self.throttle { 2.75 * dt } else { -2.75 * dt }).clamp(0.0, 36.0);
            let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
            for (axis, part) in [pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), pitch.sin()].into_iter().enumerate() {
                self.at[axis] += part * self.speed * dt / UNIT;
            }
        }
        self.path.push(self.at);
    }

    fn click(&mut self, (x, y): (i64, i64)) {
        if !self.dead_controls {
            let focal = 1440.0 * 0.866;
            self.toward = (self.yaw - self.gain * ((x as f64 - 1280.0) / focal).atan().to_degrees(),
                           self.pitch + self.gain * ((720.0 - y as f64) / focal).atan().to_degrees());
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
        // The sky's grey stands for where the ship looks.
        let grey = 2 + 4 * ((self.yaw / 4.0).floor() as i64 + (self.pitch / 4.0).floor() as i64).rem_euclid(8) as u8;
        let mut frame = RgbImage::from_pixel(2560, 1440, Rgb([grey; 3]));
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

fn fly(space: Space) -> (Map<String, Value>, Space, Vec<String>) {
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
        let speed = bsgo::state::FieldValue::new(json!((space.speed * 10.0).round() / 10.0), row.acquired_at).unwrap();
        row.fields.insert("speed".into(), speed);
        Ok(Some(Arc::new(row)))
    });
    let mut options = RunOptions::new(factory, observe, frame, "test", (2560, 1440), scratch.0.join("cancel"));
    options.scope = "synthetic".into();
    let (slept, timed) = (space.clone(), space.clone());
    let flight = FlyOptions { sleep: Arc::new(move |seconds| slept.lock().unwrap().pass(seconds)),
                              clock: Arc::new(move || timed.lock().unwrap().now), ..FlyOptions::default() };
    let result = run_fly_to(&scratch.0.join("run"), "gemino_farm", flight, options).unwrap();
    let mut end = space.lock().unwrap();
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
fn from_across_the_sector_it_stops_within_400_m_and_flies_round_the_hostile_centre() {
    let (end, log) = arrives(Space::new([-70.0, -60.0, 8.0], 200.0));
    let nearest = end.path.iter().map(|p| p[0].hypot(p[1])).fold(f64::MAX, f64::min);
    assert!(nearest >= 43.0, "{nearest} units from the centre");
    // Then it faces the near planetoid (73, -22).
    let bearing = (-22.0 - end.at[1]).atan2(73.0 - end.at[0]).to_degrees();
    let off = (end.yaw - bearing + 180.0).rem_euclid(360.0) - 180.0;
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
