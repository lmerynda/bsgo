//! `tests/test_hud_scale.py` cases added on master after the scale_marker golden was cut
//! (91bf83b): a misread HUD-factor frame keeps the confirmed factor, a selected asteroid reads
//! with a sunlit planetoid behind the card, and an NPC card never reads as an asteroid. The
//! golden replays every call too; these state the Python assertions directly.

use bsgo::fixtures;
use bsgo::hud_scale::{HudScaleTracker, ScaledHudReader, detect_scale};
use bsgo::pyjson::round_to;
use image::RgbImage;
use serde_json::{Value, json};

const MEASURED: f64 = 1.2975;

fn image(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/hud_scale/{name}"))
}

fn scale(state: &serde_json::Map<String, Value>) -> f64 {
    state["scale"].as_f64().unwrap()
}

#[test]
fn tracker_publishes_the_scale_from_the_farthest_anchors() {
    let (solo, squad) = (image("oct25-4k-solo.png"), image("oct25-4k-dark-three-buttons.png"));
    let tracker = HudScaleTracker::<&str>::default();
    let mut state = serde_json::Map::new();
    for _ in 0..3 {
        state = tracker.update(&solo, Some("a"));
    }
    assert_eq!(state["reach"], 121);
    let state = tracker.update(&squad, Some("a"));
    assert_eq!(state["reach"], 611);
    assert!((scale(&state) - MEASURED).abs() <= 0.002, "{state:?}");
    // A clearly different factor in three agreeing frames is a new HUD setting.
    let native = image("oct12-native-squad.png");
    let states: Vec<f64> = (0..3).map(|_| round_to(scale(&tracker.update(&native, Some("a"))), 2)).collect();
    assert_eq!(states, [round_to(MEASURED, 2), round_to(MEASURED, 2), 1.0]);
}

#[test]
fn one_misread_frame_keeps_the_confirmed_hud_factor() {
    // Live 2026-12-13 in Hatir (HUD 0.7028): one frame matched a squad corner in scenery and
    // measured 0.65; starting over left hull and speed unread and ended the scan pass.
    let (good, odd) = (image("dec13-2560-hud-070-card-over-planetoid.png"), image("dec13-2560-hud-070-misread-065.png"));
    assert_eq!(detect_scale(&odd).0, Some(0.65));
    let tracker = HudScaleTracker::<&str>::default();
    for _ in 0..3 {
        tracker.update(&good, Some("a"));
    }
    let state = tracker.update(&odd, Some("a"));
    assert_eq!((&state["status"], &state["scale"]), (&json!("confirmed"), &json!(0.7028)));
    assert_eq!(tracker.update(&good, Some("a"))["scale"], json!(0.7028));
}

#[test]
fn a_selected_asteroid_reads_with_a_sunlit_planetoid_behind_the_card() {
    // Live 2026-12-13 in Hatir (HUD 0.7028): the planetoid lit the card's title, range and
    // the rows above its HP bar; every click selected a rock and none counted. The HP reads
    // with the scenery at the box edges dropped, the world label names the asteroid and
    // gives the range.
    let frame = image("dec13-2560-hud-070-card-over-planetoid.png");
    let raw = ScaledHudReader::default().read(&frame, detect_scale(&frame).0.unwrap());
    let got: Vec<&Value> = ["asteroid_selected", "target_current_hp", "target_max_hp", "distance", "hull_current", "speed"]
        .iter().map(|name| &raw[*name]).collect();
    assert_eq!(got, [&json!(true), &json!(4841), &json!(4841), &json!(864), &json!(5005), &json!(0.0)]);
}

#[test]
fn an_npc_card_is_never_taken_for_an_asteroid_by_a_world_label() {
    // Its shield bar is filled: the label search does not run (and finds no asteroid).
    let frame = image("oct29-4k-card-over-asteroid.png");
    assert_ne!(ScaledHudReader::default().read(&frame, 1.2972)["asteroid_selected"], json!(true));
}
