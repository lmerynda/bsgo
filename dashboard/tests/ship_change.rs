//! test_ship_change.py: the ship change against a game scripted from live captures.
//!
//! Every frame the routine reads is a real 2026-11-24 capture in 51 Bonamist at 2560 x 1440 (packed:
//! only the regions read): the flight view, the galaxy map and the own sector's card, the arrival
//! beside the outpost, its selection, the station, and hangar thumbnails with their names.

#[path = "support/key_dispatcher.rs"]
mod support;

use bsgo::exception::Exception;
use bsgo::fixtures;
use bsgo::program::RunOptions;
use bsgo::ship::Dispatcher;
use bsgo::ship_change::{ShipChangeOptions, run_ship_change};
use bsgo::station::{self, Anchor};
use image::RgbImage;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::{KeyDispatcher, Scratch, snapshot};

fn load(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/station/{name}.png"))
}

fn map_image(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/galaxy_map/{name}.png"))
}

fn near(point: (i64, i64), target: (i64, i64), reach: i64) -> bool {
    (point.0 - target.0).abs() <= reach && (point.1 - target.1).abs() <= reach
}

/// Screens change on the clicks and keys the live game answered; anywhere else nothing happens.
struct Game {
    state: String,
    slot: Option<usize>,
    commanded: Option<usize>,
    captures: usize,
    jumped_at: usize,
    clicks: Vec<(String, (i64, i64))>,
    keys_seen: usize,
    flying: i64, // the hull maximum of the ship flown (Jormung 7147, Hel 5005)
    map: RgbImage,
    card: RgbImage,
    blank: RgbImage,
    banner: RgbImage,
    slots: Vec<(i64, i64)>,
    slot_frames: BTreeMap<usize, &'static str>,
    /// DOCK clicks the game does not take before one docks.
    dock_ignored: usize,
    /// Captures the landing banner still shows for after the jump; it takes any click for itself.
    landing: usize,
    /// Turns to the right that bring the outpost beside the arrived ship into view.
    away: usize,
    /// The hangar draws no COMMAND the reader knows.
    command_hidden: bool,
}

impl Game {
    fn new(start: &str, hangar_open: bool, flying: i64) -> Self {
        let map = map_image("map-bonamist-2560");
        let mut card = map.clone();
        bsgo::pil::paste(&mut card, &map_image("bonamist-card-2560-at-1400-650"), 1400, 650);
        let blank = RgbImage::new(2560, 1440);
        let mut landing = RgbImage::new(3840, 2160);
        bsgo::pil::paste(&mut landing, &fixtures::image("dashboard/assets/data/station/entering-banner-3840-at-1300-420.png"), 1300, 420);
        let banner = image::imageops::resize(&landing, 2560, 1440, image::imageops::FilterType::Triangle);
        let slots = station::slots().iter().map(|slot| station::point(&blank, *slot, Anchor::Centre, None)).collect();
        Game { state: start.into(), slot: hangar_open.then_some(14), commanded: None, captures: 0, jumped_at: 0, clicks: Vec::new(),
               keys_seen: 0, flying, map, card, blank, banner, slots,
               slot_frames: BTreeMap::from([(0, "slot-00-raider"), (7, "slot-07-advanced-spectre"), (11, "slot-11-advanced-hel"),
                                            (12, "slot-12-advanced-jormung")]), dock_ignored: 0, landing: 0, away: 0, command_hidden: false }
    }

    fn at(&self, place: (i64, i64), anchor: Anchor) -> (i64, i64) {
        station::point(&self.blank, place, anchor, None)
    }

    fn on_click(&mut self, point: (i64, i64)) {
        self.clicks.push((self.state.clone(), point));
        match self.state.as_str() {
            "map" if near(point, (1526, 784), 40) => self.state = "card".into(),
            "card" if (1600..=1820).contains(&point.0) && (926..=944).contains(&point.1) => {
                self.state = "jumping".into();
                self.jumped_at = self.captures;
            }
            "arrival" if self.landing > 0 => self.landing = 0, // "perform any action to enter": the click is gone
            "arrival" if self.away > 0 && point.0 > 1600 => self.away -= 1,
            "arrival" if self.away == 0 && near(point, (1771, 614), 30) => self.state = "selected".into(), // the outpost's name: DOCK shows
            "selected" if near(point, self.at(station::DOCK, Anchor::Top), 30) && self.dock_ignored > 0 => self.dock_ignored -= 1,
            "selected" if near(point, self.at(station::DOCK, Anchor::Top), 30) => self.state = "docked".into(),
            "docked" if near(point, self.at(station::HANGAR, Anchor::Bottom), 40) => {
                self.state = "hangar".into();
                self.slot = Some(0);
            }
            "hangar" => {
                if let Some(hit) = self.slots.iter().position(|slot| near(point, *slot, 25)) {
                    self.slot = Some(hit);
                } else if near(point, self.at(station::COMMAND, Anchor::Centre), 30) {
                    self.state = "confirm".into();
                } else if near(point, self.at(station::HANGAR, Anchor::Bottom), 40) {
                    self.state = "docked".into(); // the Hangar button is a toggle
                } else if near(point, self.at(station::UNDOCK, Anchor::Top), 30) {
                    self.state = "loading".into();
                }
            }
            "confirm" if near(point, self.at(station::OK, Anchor::Centre), 25) => {
                self.state = "commanded".into();
                self.commanded = self.slot;
            }
            "commanded" if near(point, self.at(station::UNDOCK, Anchor::Top), 30) => self.state = "loading".into(),
            _ => {}
        }
    }

    fn frame(&mut self, keys: &[String]) -> RgbImage {
        self.captures += 1;
        for key in &keys[self.keys_seen..] {
            if key == "N" && ["flight", "map", "card"].contains(&self.state.as_str()) {
                self.state = if self.state == "flight" { "map".into() } else { "flight".into() };
            }
        }
        self.keys_seen = keys.len();
        if self.state == "jumping" && self.captures - self.jumped_at > 2 {
            self.state = "arrival".into();
        }
        if self.state == "loading" {
            self.state = "space".into();
            self.flying = match self.commanded {
                Some(11) => 5005,
                Some(12) => 7147,
                _ => self.flying,
            };
            return self.blank.clone();
        }
        match self.state.as_str() {
            "flight" => load("flight-start"),
            "map" => self.map.clone(),
            "card" => self.card.clone(),
            "arrival" if self.landing > 0 => {
                self.landing -= 1;
                self.banner.clone()
            }
            "arrival" if self.away > 0 => load("flight-start"),
            "arrival" => load("arrival"),
            "selected" => load("outpost-selected"),
            "docked" | "confirm" | "commanded" => load("docked"),
            "hangar" if self.slot == Some(14) => load("hangar-open-surtur"),
            "hangar" => {
                let mut frame = load(self.slot.and_then(|slot| self.slot_frames.get(&slot)).copied().unwrap_or("slot-00-raider"));
                if self.command_hidden {
                    let (x, y) = self.at(station::COMMAND, Anchor::Centre);
                    bsgo::pil::paste(&mut frame, &RgbImage::new(300, 60), x - 150, y - 30);
                }
                frame
            }
            _ => self.blank.clone(), // jumping, space
        }
    }

    fn in_space(&self) -> bool {
        ["flight", "map", "card", "arrival", "selected", "space"].contains(&self.state.as_str())
    }
}

fn run_change(directory: &std::path::Path, game: &Arc<Mutex<Game>>, ship: &str) -> Map<String, Value> {
    fixtures::ensure();
    let keys = Arc::new(Mutex::new(Vec::new()));
    let clicked = game.clone();
    let dispatcher_keys = keys.clone();
    let factory = Box::new(move |backend, _run| {
        let on_click: support::OnClick = Arc::new(move |point| clicked.lock().unwrap().on_click(point));
        Ok(KeyDispatcher::new(backend, Some(on_click), dispatcher_keys) as Arc<dyn Dispatcher>)
    });
    let cancel = directory.join("cancel");
    let deadline = bsgo::clock::monotonic() + 20.0;
    let (framed, stop) = (game.clone(), cancel.clone());
    let frame = Arc::new(move || -> Result<RgbImage, Exception> {
        if bsgo::clock::monotonic() > deadline {
            let _ = std::fs::write(&stop, "test timeout");
        }
        let keys = keys.lock().unwrap().clone();
        Ok(framed.lock().unwrap().frame(&keys))
    });
    let observed = game.clone();
    let observe = Arc::new(move || {
        let game = observed.lock().unwrap();
        // The flight HUD's hull reads in space only.
        let hull = game.in_space().then_some(game.flying);
        Ok(Some(Arc::new(snapshot(hull, hull))))
    });
    let mut options = RunOptions::new(factory, observe, frame, "test", (2560, 1440), cancel);
    options.scope = "synthetic".into();
    let change = ShipChangeOptions { settle: 0.01, jump_seconds: 2.0, dock_seconds: 2.0, undock_seconds: 5.0,
        sleep: Arc::new(|seconds: f64| std::thread::sleep(std::time::Duration::from_secs_f64(seconds.min(0.01)))),
        ..ShipChangeOptions::default() };
    run_ship_change(&directory.join("run"), Some(ship), change, options).unwrap()
}

fn kinds(result: &Map<String, Value>) -> Vec<String> {
    result["loop"]["decisions"].as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap().to_string()).collect()
}

#[test]
fn from_space_it_jumps_to_the_beacon_docks_and_commands_the_hel() {
    let scratch = Scratch::new("ship-change");
    let game = Arc::new(Mutex::new(Game::new("flight", false, 7147)));
    let result = run_change(&scratch.0, &game, "Hel");
    let kinds = kinds(&result);
    assert_eq!(result["reason"], "ship_changed", "{kinds:?}");
    assert_eq!(result["sector"], "51 BONAMIST");
    let wanted = ["beacon_jump", "outpost_selected", "dock", "ship_found", "undocked"];
    let seen: Vec<&str> = kinds.iter().map(String::as_str).filter(|k| wanted.contains(k)).collect();
    assert_eq!(seen, wanted);
    assert_eq!(game.lock().unwrap().commanded, Some(11), "the Advanced Hel's thumbnail, not the Advanced Spectre's");
    assert_eq!(result["steps"], serde_json::json!(["beacon_jump", "dock", "ship", "undock"]));
    assert!(scratch.0.join("run").join("frames").join("00-start.png").exists(), "every step's frame kept");
}

#[test]
fn flying_the_wanted_ship_already_it_does_not_dock() {
    let scratch = Scratch::new("ship-change");
    let game = Arc::new(Mutex::new(Game::new("flight", false, 5005)));
    let result = run_change(&scratch.0, &game, "Hel");
    assert_eq!(result["reason"], "ship_already");
    assert!(game.lock().unwrap().clicks.is_empty(), "no outpost, no dock, no hangar");
}

#[test]
fn docked_with_the_hangar_open_it_does_not_shut_it() {
    // Live: the Hangar button is a toggle; a click on it with the hangar open shut it, and all
    // fifteen thumbnail clicks then landed on the station's empty view.
    let scratch = Scratch::new("ship-change");
    let game = Arc::new(Mutex::new(Game::new("hangar", true, 7147)));
    let result = run_change(&scratch.0, &game, "Jormung");
    assert_eq!(result["reason"], "ship_changed");
    let game = game.lock().unwrap();
    assert_eq!(game.commanded, Some(12));
    let hangar = game.at(station::HANGAR, Anchor::Bottom);
    assert!(!game.clicks.iter().any(|(_, point)| near(*point, hangar, 40)), "the Hangar button never clicked");
}

#[test]
fn a_ship_not_found_in_the_hangar_is_an_auto_stop_with_its_cause() {
    let scratch = Scratch::new("ship-change");
    let mut start = Game::new("hangar", true, 7147);
    start.slot_frames.remove(&11); // the Hel's thumbnail shows a Raider: no Hel in this hangar
    let game = Arc::new(Mutex::new(start));
    let result = run_change(&scratch.0, &game, "Hel");
    assert_eq!(result["reason"], "ship_not_in_hangar");
    let game = game.lock().unwrap();
    assert_eq!(game.commanded, None, "nothing commanded");
    assert_eq!(game.clicks.len(), station::slots().len(), "each thumbnail once, then stop");
}

#[test]
fn an_unknown_ship_is_refused_before_any_input() {
    let scratch = Scratch::new("ship-change");
    let factory = Box::new(|_backend, _run| -> Result<Arc<dyn Dispatcher>, Exception> { panic!("no dispatcher for a refused run") });
    let options = RunOptions::new(factory, Arc::new(|| Ok(None)), Arc::new(|| Ok(RgbImage::new(4, 4))), "test", (2560, 1440),
                                  scratch.0.join("cancel"));
    let error = run_ship_change(&scratch.0.join("run"), Some("Surtur"), ShipChangeOptions::default(), options).unwrap_err();
    assert_eq!(error.described(), "ValueError: unknown ship: Surtur");
}

#[test]
fn a_sector_card_without_a_beacon_row_ends_with_its_own_cause() {
    // Live 2026-12-24: 47 Tartalon, a home sector, offers no Beacon on its own card, and the run
    // ended as beacon_jump_failed though no jump was tried.
    let scratch = Scratch::new("ship-change");
    let mut start = Game::new("flight", false, 7147);
    for y in 830..1050 {
        for x in 1575..1815 {
            start.card.put_pixel(x, y, image::Rgb([187, 187, 187])); // the card's body where its rows are
        }
    }
    let game = Arc::new(Mutex::new(start));
    let result = run_change(&scratch.0, &game, "Hel");
    assert_eq!(result["reason"], "no_beacon_row");
    assert_eq!(result["steps"], serde_json::json!([]));
    assert_eq!(game.lock().unwrap().state, "flight", "the map is closed again");
}

/// Live 2026-12-25 in Exrun: the click on the outpost's name was sent under the landing banner, which
/// took it, and the run ended dock_not_offered.
#[test]
fn nothing_is_clicked_under_the_landing_banner() {
    let scratch = Scratch::new("ship-change");
    let mut game = Game::new("flight", false, 7147);
    game.landing = 3;
    let game = Arc::new(Mutex::new(game));
    let result = run_change(&scratch.0, &game, "Hel");
    let kinds = kinds(&result);
    assert_eq!(result["reason"], "ship_changed", "{kinds:?}");
    let game = game.lock().unwrap();
    let arrival: Vec<_> = game.clicks.iter().filter(|(state, _)| state == "arrival").collect();
    assert_eq!(arrival.len(), 1, "one click, on the outpost's name, once the banner is gone: {arrival:?}");
}

/// Live 2026-12-29 in Hatir: the outpost's name was not in the view the ship arrived with; it looked
/// at that same view for 30 s, and the run ended dock_not_offered.
#[test]
fn an_outpost_beside_the_view_is_turned_to() {
    let scratch = Scratch::new("ship-change");
    let mut game = Game::new("flight", false, 7147);
    game.away = 1;
    let game = Arc::new(Mutex::new(game));
    let result = run_change(&scratch.0, &game, "Hel");
    let kinds = kinds(&result);
    assert_eq!(result["reason"], "ship_changed", "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| *k == "turned").count(), 1, "{kinds:?}");
    let frames = std::fs::read_dir(scratch.0.join("run").join("frames")).unwrap();
    assert_eq!(frames.filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().ends_with("-look.png")).count(), 1, "the view turned from is kept");
}

/// Live 2026-12-24 at Gemino: the first DOCK click, 0.3 s after the button showed, was not taken.
#[test]
fn a_dock_click_the_game_does_not_take_is_clicked_again() {
    let scratch = Scratch::new("ship-change");
    let mut game = Game::new("flight", false, 7147);
    game.dock_ignored = 1;
    let game = Arc::new(Mutex::new(game));
    let result = run_change(&scratch.0, &game, "Hel");
    let kinds = kinds(&result);
    assert_eq!(result["reason"], "ship_changed", "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| *k == "dock_again").count(), 1, "{kinds:?}");
    let game = game.lock().unwrap();
    let dock = game.at(station::DOCK, Anchor::Top);
    assert!(!game.clicks.iter().any(|(state, point)| state == "docked" && near(*point, dock, 30)), "UNDOCK sits where DOCK was: never clicked once docked");
}

/// Live 2026-12-24 at 4K: COMMAND was missed, the Hel taken for the ship flown, the old ship undocked,
/// and the run ended ship_changed.
#[test]
fn undocking_in_another_ship_is_no_ship_change() {
    let scratch = Scratch::new("ship-change");
    let mut start = Game::new("hangar", true, 7147);
    start.command_hidden = true;
    let game = Arc::new(Mutex::new(start));
    let result = run_change(&scratch.0, &game, "Hel");
    assert_eq!(result["reason"], "ship_not_changed", "{:?}", kinds(&result));
}
