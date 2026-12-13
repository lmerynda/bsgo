//! test_selected_target.py on the same fixtures: the measured 3096 x 1704 card through the startup
//! recognizer and game_state_view, card loss, and the live native 2560 cards.

use bsgo::game_observation::game_state_view;
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::pil;
use bsgo::recognition::load_hud_reader;
use bsgo::selected_target::SelectedTargetReader;
use bsgo::ship_telemetry::ShipTelemetryReader;
use bsgo::startup_layout::{PROFILE, StartupHudRecognizer};
use bsgo::state::Snapshot;
use image::{Rgb, RgbImage};
use serde_json::{Map, Value};

fn card_frame() -> RgbImage {
    let mut image = RgbImage::new(3096, 1704);
    let crop = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/selected-target/asteroid-4674-range-1421.png");
    pil::paste(&mut image, &crop, 988, 74);
    image
}

fn recognizer() -> StartupHudRecognizer {
    StartupHudRecognizer::new((3096, 1704), PROFILE, Box::new(|| false), None).unwrap()
}

fn black(image: &mut RgbImage, (x0, y0, x1, y1): (u32, u32, u32, u32)) {
    for y in y0..y1 {
        for x in x0..x1 {
            image.put_pixel(x, y, Rgb([0, 0, 0]));
        }
    }
}

#[test]
fn native_card_shared_with_mining_off_and_stale_values_expire() {
    let image = card_frame();
    let mut reader = recognizer();
    let at = bsgo::clock::monotonic();
    let sample = NativeFrame::new(1, 1, PROFILE, at, image.width(), image.height(), image.as_raw().clone(),
                                  WindowGeometry::new(1, 2, "numeric-only fixture", (3096, 1704), (0, 0))).unwrap();
    let result = reader.recognize(&sample).unwrap();
    let mut snapshot = Snapshot::new(1, 1, 1, at, at, PROFILE, (3096, 1704), result.fields.clone());
    snapshot.healthy = result.healthy;
    snapshot.reason = result.reason.clone();
    let view = game_state_view(Some(&snapshot), at + 0.5);
    let target = &view["target"];
    assert_eq!(target["present"], true);
    assert_eq!(target["kind"]["value"], "asteroid");
    assert_eq!(target["distance"]["value"], 1421);
    assert_eq!(target["current_hp"]["value"], 4674);
    assert!(!result.fields["asteroid_selected"].valid);
    assert_eq!(target["input_authorized"], false);
    let stale = &game_state_view(Some(&snapshot), at + 2.1)["target"];
    assert!(stale["present"].is_null());
    assert!(stale["current_hp"]["value"].is_null());
}

#[test]
fn card_loss_never_reuses_values_or_claims_no_selection() {
    let mut image = card_frame();
    let reader = recognizer();
    assert_eq!(reader.selected_target.read(&image, None)["present"], true);
    black(&mut image, (1093, 100, 1300, 129));
    let missing = reader.selected_target.read(&image, None);
    assert!(missing["present"].is_null());
    assert!(missing["distance"].is_null());
    assert!(missing["current_hp"].is_null());
}

#[test]
fn unreadable_title_does_not_discard_target_ratio() {
    let mut image = card_frame();
    black(&mut image, (999, 74, 1135, 94));
    let target = recognizer().selected_target.read(&image, None);
    assert_eq!(target["present"], true);
    assert!(target["kind"].is_null());
    assert_eq!(target["current_hp"], 4674);
}

#[test]
fn partial_range_and_unknown_layout_are_rejected() {
    let mut image = card_frame();
    black(&mut image, (1020, 187, 1028, 213));
    let reader = recognizer();
    assert!(reader.selected_target.read(&image, None)["distance"].is_null());
    // image.resize((2560, 1440)): Pillow's default filter for RGB is BICUBIC.
    let small = pil::resize_rgb(&image, 2560, 1440, pil::Filter::Bicubic);
    assert!(reader.selected_target.read(&small, None)["present"].is_null());
}

fn native_reader() -> SelectedTargetReader {
    SelectedTargetReader::new(&ShipTelemetryReader::new(load_hud_reader(PROFILE, None).unwrap().large().cloned().unwrap()))
}

fn card(reader: &SelectedTargetReader, name: &str) -> Map<String, Value> {
    reader.read(&bsgo::fixtures::image(&format!("tools/offline-bot/tests/fixtures/target_cards/{name}.png")), None)
}

#[test]
fn partial_bars_read_hp_shield_and_range() {
    let reader = native_reader();
    for (name, expected) in [("npc-1091-of-2364", [1091, 2364, 273, 300, 1296]), ("npc-611-of-2364-slash-visible", [611, 2364, 275, 300, 1205]),
                             ("player-4719-full", [4719, 4719, 748, 750, 1791]), ("player-9031-of-9129", [9031, 9129, 695, 750, 1741])] {
        let card = card(&reader, name);
        assert_eq!(card["present"], true, "{name}");
        assert!(card["kind"].is_null(), "{name}");
        let read: Vec<i64> = ["current_hp", "max_hp", "shield_current", "shield_max", "distance"].iter()
            .map(|k| card[*k].as_i64().unwrap_or(-1)).collect();
        assert_eq!(read, expected, "{name}");
    }
}

#[test]
fn hidden_or_obstructed_hp_stays_unknown_but_the_target_is_present() {
    let reader = native_reader();
    for name in ["hp-hidden-dashes", "hp-overlay-line"] {
        let card = card(&reader, name);
        assert_eq!(card["present"], true, "{name}");
        assert!(card["current_hp"].is_null() && card["max_hp"].is_null(), "{name}");
        assert!(!card["distance"].is_null(), "{name}");
    }
}

#[test]
fn empty_card_area_is_not_a_target() {
    let card = native_reader().read(&RgbImage::new(2560, 1440), None);
    assert!(card["present"].is_null());
    assert!(card["current_hp"].is_null());
}
