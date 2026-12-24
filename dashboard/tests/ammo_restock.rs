//! tools/offline-bot/tests/test_ammo_restock.py, reproduced: plate counts off six live Gemino
//! frames, the panel and buy button seen only when they show, and the restock run against a
//! simulated SWITCH AMMO panel.

use bsgo::ammo_plates::{read_ammo, rocket_ammo};
use bsgo::ammo_restock::{AmmoRestock, BUY, CLOSE, EXPAND, Vision, buy_ready, panel_open};
use bsgo::fixtures;
use bsgo::weapon_slots::slot_centre;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const ROCKETS: [u8; 6] = [2, 3, 4, 5, 6, 7];

fn frame(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/ammo/{name}"))
}

#[test]
fn the_rocket_pool_reads_off_the_plates_at_nearby_hud_scales() {
    for (name, count) in [("nov13-ammo-3026-idle.png", 3026), ("nov13-ammo-1552-firing.png", 1552),
                          ("nov14-ammo-751-no-panel.png", 751), ("nov14-ammo-panel-standard-646.png", 646),
                          ("nov14-ammo-panel-bought-666.png", 666)] {
        let image = frame(name);
        for scale in [0.86, 0.8655, 0.8678, 0.872] {
            assert_eq!(rocket_ammo(&image, scale, &ROCKETS), Some(count), "{name} at {scale}");
        }
    }
}

#[test]
fn a_firing_slots_outline_ring_never_reads_as_a_digit() {
    let image = frame("nov13-ammo-1552-firing.png");
    for scale in [0.86, 0.8655, 0.8678, 0.872] {
        let readings: Vec<_> = ROCKETS.iter().map(|&slot| read_ammo(&image, scale, slot)).collect();
        assert!(readings.iter().all(|r| matches!(r, None | Some(1552))), "{scale}: {readings:?}");
    }
}

#[test]
fn the_lasers_plates_read_their_own_count() {
    assert_eq!(read_ammo(&frame("nov13-ammo-3026-idle.png"), 0.8678, 8), Some(7691));
}

#[test]
fn the_panel_and_its_buy_button_are_seen_only_when_they_show() {
    for (name, shown, buy) in [("nov14-ammo-751-no-panel.png", false, false), ("nov13-ammo-1552-firing.png", false, false),
                               ("nov14-ammo-panel-open.png", true, false), ("nov14-ammo-panel-standard-646.png", true, true),
                               ("nov14-ammo-panel-bought-666.png", true, true)] {
        let image = frame(name);
        for scale in [0.855, 0.8655, 0.8678, 0.875] {
            assert_eq!(panel_open(&image, scale, 3), shown, "{name} at {scale}");
            assert_eq!(buy_ready(&image, scale, 3), buy, "{name} at {scale}");
        }
    }
}

/// The SWITCH AMMO panel as the game runs it (GamePanel in the Python test).
struct GamePanel {
    ammo: i64,
    tylium: i64,
    opens: bool,
    state: &'static str,
    steers: u32,
    clicks: Vec<(i64, i64, String)>,
    buys: Vec<(i64, i64)>,
    tracker: u32,
}

const SIZE: (u32, u32) = (2560, 1440);
const SCALE: f64 = 0.8655;

impl GamePanel {
    fn new(ammo: i64, tylium: i64, opens: bool) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(GamePanel { ammo, tylium, opens, state: "closed", steers: 0, clicks: Vec::new(), buys: Vec::new(), tracker: 0 }))
    }

    fn near(x: i64, y: i64, offset: (f64, f64)) -> bool {
        let (px, py) = (SIZE.0 as f64 - offset.0 * SCALE, SIZE.1 as f64 - offset.1 * SCALE);
        (x as f64 - px).hypot(y as f64 - py) <= 12.0
    }

    fn click(&mut self, x: i64, y: i64, button: &str) {
        self.clicks.push((x, y, button.into()));
        let slot = slot_centre(3, SIZE, SCALE);
        if button == "right" && (x as f64 - slot.0).hypot(y as f64 - slot.1) <= 6.0 {
            self.state = if self.state == "closed" { if self.opens { "open" } else { "closed" } } else { "closed" };
        } else if self.state != "closed" && button == "left" && Self::near(x, y, CLOSE) {
            self.state = "closed";
            self.tracker += 1;
        } else if self.state == "open" && button == "left" && Self::near(x, y, EXPAND) {
            self.state = "expanded";
        } else if self.state == "expanded" && button == "left" && Self::near(x, y, BUY) {
            self.buys.push((x, y));
            if self.tylium >= 2000 {
                self.tylium -= 2000;
                self.ammo += 20;
            }
        } else {
            self.steers += 1;
        }
    }
}

/// The patched vision: the panel's state and the pool, read from the simulation.
struct Simulated(Rc<RefCell<GamePanel>>);

impl Vision for Simulated {
    type Image = &'static str;
    fn size(&self, _: &&'static str) -> (u32, u32) {
        SIZE
    }
    fn panel_open(&self, image: &&'static str, _: f64, _: u8) -> bool {
        *image != "closed"
    }
    fn buy_ready(&self, image: &&'static str, _: f64, _: u8) -> bool {
        *image == "expanded"
    }
    fn read_ammo(&self, _: &&'static str, _: f64, _: u8) -> Option<i64> {
        Some(self.0.borrow().ammo)
    }
}

struct Outcome {
    tried: bool,
    decisions: Vec<(String, Map<String, Value>)>,
    gaps: Vec<f64>,
}

fn restock(game: &Rc<RefCell<GamePanel>>, enabled: bool) -> Outcome {
    let gaps = Arc::new(Mutex::new(Vec::new()));
    let mut restock = AmmoRestock::with_vision(Simulated(game.clone()));
    let sink = gaps.clone();
    restock.sleep = Box::new(move |s| sink.lock().unwrap().push(s));
    restock.enabled = Box::new(move || enabled);
    let mut decisions = Vec::new();
    let ammo = game.borrow().ammo;
    let tried = restock.check(&json!(ammo), Some(SCALE), 3, 0.0, &mut || game.borrow().state,
                              &mut |x, y, button| game.borrow_mut().click(x, y, button),
                              &mut |kind, detail| decisions.push((kind.to_string(), detail)));
    let gaps = gaps.lock().unwrap().clone();
    Outcome { tried, decisions, gaps }
}

#[test]
fn a_low_pool_gets_one_batch_of_2000_rounds_and_the_panel_is_closed() {
    let game = GamePanel::new(250, 10_000_000, true);
    let out = restock(&game, true);
    let game = game.borrow();
    assert!(out.tried);
    assert_eq!((game.ammo, game.buys.len(), 10_000_000 - game.tylium), (2250, 100, 200_000));
    assert_eq!(game.state, "closed");
    assert_eq!(game.steers, 0, "no click landed on space");
    assert_eq!(game.tracker, 0, "closed by a second right-click, not through the quest tracker");
    assert_eq!(game.clicks.iter().filter(|c| c.2 == "right").count(), 2);
    let (kind, detail) = out.decisions.last().unwrap();
    assert_eq!(kind, "restock_bought");
    assert_eq!(detail["bought"], 2000);
}

#[test]
fn buy_clicks_come_six_or_seven_a_second_and_never_twice_alike() {
    let game = GamePanel::new(250, 10_000_000, true);
    let out = restock(&game, true);
    let clicks: Vec<f64> = out.gaps.iter().copied().filter(|g| *g != 0.8 && *g != 0.25).collect(); // not the settles or the reads
    assert_eq!(clicks.len(), 100);
    let mean = clicks.iter().sum::<f64>() / clicks.len() as f64;
    assert!(1.0 / 7.5 < mean && mean < 1.0 / 5.5, "{mean}");
    let mut distinct = clicks.clone();
    distinct.sort_by(|a, b| a.partial_cmp(b).unwrap());
    distinct.dedup();
    assert!(distinct.len() > 90);
    let mut buys = game.borrow().buys.clone();
    buys.sort();
    buys.dedup();
    assert!(buys.len() > 20, "the click point moves a little each time");
}

#[test]
fn running_out_of_tylium_ends_the_batch_early_and_closes_the_panel() {
    let game = GamePanel::new(250, 30 * 2000, true);
    let out = restock(&game, true);
    let game = game.borrow();
    assert_eq!(game.ammo, 250 + 30 * 20);
    assert!(game.buys.len() <= 50, "stops once two reads show no new rounds");
    assert_eq!(out.decisions.last().unwrap().0, "restock_rounds_stopped");
    assert_eq!((game.state, game.steers), ("closed", 0));
}

#[test]
fn a_panel_that_does_not_open_gets_no_further_click() {
    let game = GamePanel::new(250, 10_000_000, false);
    let out = restock(&game, true);
    assert!(out.tried);
    assert_eq!(game.borrow().clicks.iter().map(|c| c.2.as_str()).collect::<Vec<_>>(), ["right"]);
    assert_eq!(out.decisions.last().unwrap().0, "restock_no_panel");
}

#[test]
fn a_pool_above_the_threshold_or_a_switched_off_restock_clicks_nothing() {
    for (game, enabled) in [(GamePanel::new(300, 10_000_000, true), true), (GamePanel::new(50, 10_000_000, true), false)] {
        let out = restock(&game, enabled);
        assert!(!out.tried);
        assert!(game.borrow().clicks.is_empty());
    }
}
