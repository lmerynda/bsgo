//! test_travel.py: travel by galaxy-map hops against a game scripted from the live 2026-11-24 trip
//! Bonamist -> Muninn -> Hatir at 2560 x 1440: Hatir's card from Bonamist (no jump rows: out of
//! range), Muninn's (Sector and Beacon rows), Hatir's from Muninn, and each sector's top bar on
//! arrival ("H?IR": at this size Hatir's A and T read as one glyph).

#[path = "support/key_dispatcher.rs"]
mod support;

use bsgo::exception::Exception;
use bsgo::fixtures;
use bsgo::galaxy_map::{SECTORS, distance_ly, jump_rows, sector_point};
use bsgo::program::RunOptions;
use bsgo::ship::Dispatcher;
use bsgo::travel::{TravelOptions, run_travel};
use image::RgbImage;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::{KeyDispatcher, Scratch, snapshot};

type Reach = BTreeMap<(&'static str, &'static str), (&'static str, (i64, i64, i64, i64))>;

fn cards() -> Reach {
    BTreeMap::from([
        (("51 BONAMIST", "HATIR"), ("travel-card-hatir-out-of-range", (1100, 270, 1560, 560))),
        (("51 BONAMIST", "MUNINN"), ("travel-card-muninn", (1350, 450, 1810, 740))),
        (("MUNINN", "HATIR"), ("travel-card-hatir-from-muninn", (1100, 270, 1560, 560))),
    ])
}

fn bar(here: &str) -> &'static str {
    match here {
        "51 BONAMIST" => "flight-bonamist-top-bar-2560",
        "MUNINN" => "flight-muninn-top-bar-2560",
        _ => "flight-hatir-top-bar-2560",
    }
}

fn load(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/galaxy_map/{name}.png"))
}

fn cut(name: &str, area: (i64, i64, i64, i64)) -> RgbImage {
    bsgo::pil::crop(&load(name), area.0, area.1, area.2, area.3)
}

/// N opens the map; a click on a sector opens its card as seen from here; a click on one of its
/// jump rows jumps there (two captures of tunnel, then the new sector's top bar).
struct Galaxy {
    here: &'static str,
    reach: Reach,
    /// Every other sector's click opens Hatir's out-of-range card beside it.
    elsewhere: bool,
    opened: Vec<&'static str>,
    map_open: bool,
    card: Option<&'static str>,
    jumping: u32,
    /// A drone empties the hull during the countdown: the jump never fires.
    destroyed_in_countdown: bool,
    hull: i64,
    keys_seen: usize,
    map: RgbImage,
    jumps: Vec<(&'static str, &'static str, &'static str)>,
    backend: Option<Arc<bsgo::input::RecordingInputBackend>>,
}

impl Galaxy {
    fn new(here: &'static str, reach: Reach, elsewhere: bool) -> Self {
        fixtures::ensure();
        Galaxy { here, reach, elsewhere, opened: Vec::new(), map_open: false, card: None, jumping: 0, destroyed_in_countdown: false, hull: 5005, keys_seen: 0,
                 map: load("map-bonamist-2560"), jumps: Vec::new(), backend: None }
    }

    fn view(&self) -> RgbImage {
        let mut frame = self.map.clone();
        if let Some(card) = self.card {
            if let Some((name, area)) = self.reach.get(&(self.here, card)) {
                bsgo::pil::paste(&mut frame, &cut(name, *area), area.0, area.1);
            } else {
                // Hatir's out-of-range card, cut 52 x 78 px left of and above its click.
                let (x, y) = sector_point(Some(&self.map), Some(card)).unwrap();
                bsgo::pil::paste(&mut frame, &cut("travel-card-hatir-out-of-range", (1100, 270, 1560, 560)), x - 52, y - 78);
            }
        }
        frame
    }

    fn on_click(&mut self, point: (i64, i64)) {
        if !self.map_open {
            return;
        }
        if let Some(card) = self.card {
            let at = sector_point(Some(&self.map), Some(card)).map(|(x, y)| (x as f64, y as f64));
            let rows = jump_rows(Some(&self.view()), at, 1440.0 / 1665.0);
            if let Some(hit) = rows.iter().position(|row| (point.0 - row.0).abs() < 60 && (point.1 - row.1).abs() < 8) {
                self.jumps.push((self.here, card, if hit == rows.len() - 1 { "beacon" } else { "sector" }));
                if self.destroyed_in_countdown {
                    (self.hull, self.map_open, self.card) = (0, false, None);
                    return;
                }
                (self.here, self.jumping, self.map_open, self.card) = (card, 3, false, None);
                return;
            }
        }
        for (sector, _) in SECTORS {
            let target = sector_point(Some(&self.map), Some(sector)).unwrap();
            if (point.0 - target.0).abs() <= 8 && (point.1 - target.1).abs() <= 8 {
                self.opened.push(sector);
                self.card = (self.reach.contains_key(&(self.here, *sector)) || self.elsewhere).then_some(*sector);
                return;
            }
        }
    }

    fn frame(&mut self, keys: &[String]) -> RgbImage {
        for key in &keys[self.keys_seen..] {
            if key == "N" || key == "Escape" {
                (self.map_open, self.card) = (key == "N" && !self.map_open, None);
            }
        }
        self.keys_seen = keys.len();
        if self.jumping > 0 {
            self.jumping -= 1;
            return RgbImage::new(2560, 1440); // the jump tunnel: no top bar
        }
        if self.map_open { self.view() } else { load(bar(self.here)) }
    }
}

fn travel(directory: &std::path::Path, galaxy: &Arc<Mutex<Galaxy>>, sector: &str) -> Result<Map<String, Value>, Exception> {
    let keys = Arc::new(Mutex::new(Vec::new()));
    let (clicked, dispatcher_keys) = (galaxy.clone(), keys.clone());
    let factory = Box::new(move |backend: Arc<bsgo::input::RecordingInputBackend>, _run| {
        clicked.lock().unwrap().backend = Some(backend.clone());
        let on_click: support::OnClick = Arc::new(move |point| clicked.lock().unwrap().on_click(point));
        Ok(KeyDispatcher::new(backend, Some(on_click), dispatcher_keys) as Arc<dyn Dispatcher>)
    });
    let cancel = directory.join("cancel");
    let deadline = bsgo::clock::monotonic() + 20.0;
    let (framed, stop) = (galaxy.clone(), cancel.clone());
    let frame = Arc::new(move || -> Result<RgbImage, Exception> {
        if bsgo::clock::monotonic() > deadline {
            let _ = std::fs::write(&stop, "test timeout");
        }
        let keys = keys.lock().unwrap().clone();
        Ok(framed.lock().unwrap().frame(&keys))
    });
    let observed = galaxy.clone();
    let observe = Arc::new(move || {
        let galaxy = observed.lock().unwrap();
        let hull = (galaxy.jumping == 0).then_some(galaxy.hull);
        Ok(Some(Arc::new(snapshot(hull, Some(5005)))))
    });
    let mut options = RunOptions::new(factory, observe, frame, "test", (2560, 1440), cancel);
    options.scope = "synthetic".into();
    let hops = TravelOptions { settle: 0.01, jump_seconds: 3.0,
        sleep: Arc::new(|seconds: f64| std::thread::sleep(std::time::Duration::from_secs_f64(seconds.min(0.01)))),
        ..TravelOptions::default() };
    run_travel(&directory.join("run"), Some(sector), hops, options)
}

fn kinds(result: &Map<String, Value>) -> Vec<String> {
    result["loop"]["decisions"].as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap().to_string()).collect()
}

#[test]
fn hatir_out_of_range_is_reached_through_muninn_and_its_beacon() {
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("51 BONAMIST", cards(), false)));
    let result = travel(&scratch.0, &galaxy, "HATIR").unwrap();
    assert_eq!(result["reason"], "arrived", "{:?}", kinds(&result));
    let galaxy = galaxy.lock().unwrap();
    // A hop on the way takes the cheaper Sector row; the destination its Beacon row.
    assert_eq!(galaxy.jumps, [("51 BONAMIST", "MUNINN", "sector"), ("MUNINN", "HATIR", "beacon")]);
    let hops = result["hops"].as_array().unwrap();
    assert_eq!(hops.iter().map(|hop| hop["to"].as_str().unwrap()).collect::<Vec<_>>(), ["MUNINN", "HATIR"]);
    assert_eq!(hops.last().unwrap()["read"], "HATIR");
    assert!(!galaxy.map_open, "the map closed behind each jump");
}

/// Live 2026-12-24 at 4K: the jump row lay over the weapon slots once the map closed, the resting
/// mouse kept a slot's tooltip over the speed readout, and the fly_to after the jump ended speed_unread.
#[test]
fn after_each_jump_the_mouse_rests_above_the_ship_off_the_hud() {
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("51 BONAMIST", cards(), false)));
    let result = travel(&scratch.0, &galaxy, "HATIR").unwrap();
    assert_eq!(result["reason"], "arrived", "{:?}", kinds(&result));
    let records = galaxy.lock().unwrap().backend.clone().unwrap().records();
    let mouse: Vec<_> = records.iter().filter(|r| r.x.is_some()).collect();
    let jumps: Vec<usize> = mouse.iter().enumerate().filter(|(_, r)| r.reason.contains("galaxy_jump") && !r.reason.contains("mouse_off_hud")).map(|(i, _)| i).collect();
    assert_eq!(jumps.len(), 2, "{mouse:?}");
    for i in jumps {
        let rest = mouse.get(i + 1).unwrap_or_else(|| panic!("nothing after the jump click: {mouse:?}"));
        assert!(rest.reason.contains("galaxy_jump_mouse_off_hud"), "{rest:?}");
        assert_eq!((rest.x, rest.y), (Some(1280), Some(432)), "the middle of the view, 30% down");
    }
}

#[test]
fn already_there_it_jumps_nowhere() {
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("MUNINN", cards(), false)));
    let result = travel(&scratch.0, &galaxy, "MUNINN").unwrap();
    assert_eq!(result["reason"], "arrived");
    assert!(galaxy.lock().unwrap().jumps.is_empty());
}

/// Live 2026-12-20: destroyed 7 s into the countdown in Hatir, hull 0/5005 under the recovery dialog.
#[test]
fn a_ship_destroyed_before_the_jump_fires_ends_as_destroyed() {
    let scratch = Scratch::new("travel");
    let mut galaxy = Galaxy::new("MUNINN", cards(), false);
    galaxy.destroyed_in_countdown = true;
    let galaxy = Arc::new(Mutex::new(galaxy));
    let result = travel(&scratch.0, &galaxy, "HATIR").unwrap();
    assert_eq!(result["reason"], "destroyed", "{:?}", kinds(&result));
    assert_eq!(galaxy.lock().unwrap().jumps.len(), 1);
}

fn out_of_range_only() -> Reach {
    let all = cards();
    BTreeMap::from([(("51 BONAMIST", "HATIR"), all[&("51 BONAMIST", "HATIR")])])
}

#[test]
fn no_sector_in_range_is_an_auto_stop_with_no_route() {
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("51 BONAMIST", out_of_range_only(), false)));
    let result = travel(&scratch.0, &galaxy, "HATIR").unwrap();
    assert_eq!(result["reason"], "no_route");
    let galaxy = galaxy.lock().unwrap();
    assert!(galaxy.jumps.is_empty());
    assert!(!galaxy.map_open);
}

#[test]
fn a_short_range_ship_never_opens_a_sector_as_far_as_one_out_of_range() {
    // Live 2026-11-30 a Jormung (~10 LY) failed Hatir -> 47 Tartalon: four guessed hops, all out
    // of range. Now every sector on the way may be tried, nearest the target first, but a card
    // without jump rows rules out every sector at least as far from here.
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("51 BONAMIST", out_of_range_only(), true)));
    let result = travel(&scratch.0, &galaxy, "HATIR").unwrap();
    assert_eq!(result["reason"], "no_route");
    let galaxy = galaxy.lock().unwrap();
    assert!(galaxy.jumps.is_empty());
    assert_eq!(galaxy.opened[0], "HATIR");
    let far: Vec<f64> = galaxy.opened[1..].iter().map(|name| distance_ly("51 BONAMIST", name)).collect();
    assert!(far.len() >= 2, "{:?}", galaxy.opened);
    assert!(far.windows(2).all(|pair| pair[0] > pair[1]), "each card opened is nearer than every one before: {far:?}");
    assert!(galaxy.opened.len() <= 13, "a card budget per hop");
    assert!(!galaxy.map_open);
}

#[test]
fn a_sector_never_measured_is_refused_before_any_input() {
    let scratch = Scratch::new("travel");
    let galaxy = Arc::new(Mutex::new(Galaxy::new("51 BONAMIST", cards(), false)));
    let error = travel(&scratch.0, &galaxy, "NOWHERE").unwrap_err();
    assert_eq!(error.described(), "ValueError: sector_unknown: NOWHERE");
}

#[test]
fn a_small_hud_map_finds_its_frame_and_the_own_sector_circle() {
    // Live 2026-12-16 at HUD 0.72 on 1440: the map's bottom line was too dim for the red mask, the
    // bottom fell on the nebula, Hatir's point landed 80 px left of its circle and no card opened.
    let panel = fixtures::image("dashboard/assets/data/map-hatir-hud-072-2560-at-699-288.png");
    let mut frame = RgbImage::from_pixel(2560, 1440, image::Rgb([0, 0, 0]));
    bsgo::pil::paste(&mut frame, &panel, 699, 288);
    let (left, top, _, bottom) = bsgo::galaxy_map::map_area(Some(&frame)).unwrap();
    assert_eq!((left, top, bottom), (699, 288, 1096));
    let (x, y) = sector_point(Some(&frame), Some("HATIR")).unwrap();
    // Hatir's circle on this map is centred near (1187, 448), radius ~28 px.
    assert!((x - 1187).abs() <= 10 && (y - 448).abs() <= 10, "({x}, {y})");
}
