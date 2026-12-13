//! tools/offline-bot/tests/test_display_bars.py, reproduced: later live hull/energy crops
//! (excluded from font calibration, labeled visually) through the startup recognizer.

use bsgo::pil;
use bsgo::startup_layout::{Context, PROFILE, StartupHudRecognizer};
use image::{Rgb, RgbImage};
use serde_json::{Value, json};

fn fixture(index: u32) -> RgbImage {
    let mut image = RgbImage::new(3096, 1704);
    let crop = bsgo::fixtures::image(&format!("tools/hud-reader/fixtures/ship-telemetry-20261011/own-bars-{index}.png"));
    pil::paste(&mut image, &crop, 147, 104);
    image
}

fn recognizer() -> StartupHudRecognizer {
    StartupHudRecognizer::new((3096, 1704), PROFILE, Box::new(|| false), None).unwrap()
}

/// PIL's `rectangle(box, fill='black')`: both corners inclusive.
fn black(image: &mut RgbImage, (x0, y0, x1, y1): (u32, u32, u32, u32)) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            image.put_pixel(x, y, Rgb([0, 0, 0]));
        }
    }
}

fn live_crop() -> Option<Context> {
    Some((0, "live crop".into(), (3096, 1704), None, None))
}

#[test]
fn independent_live_crops_match_visual_labels() {
    let reader = recognizer();
    for (index, energy) in [(7, 772), (8, 797), (9, 819)] {
        let result = reader.game_state.reader.read_display_bars(&fixture(index)).unwrap();
        assert_eq!((&result["hull_current"], &result["hull_max"]), (&json!(5210), &json!(5210)), "own-bars-{index}");
        assert_eq!((&result["energy_current"], &result["energy_max"]), (&json!(energy), &json!(827)), "own-bars-{index}");
    }
}

#[test]
fn three_fresh_frames_then_independent_missing_instrument() {
    let mut reader = recognizer();
    let mut result = serde_json::Map::new();
    for (sequence, index) in [(1, 7), (2, 8), (3, 9)] {
        result = reader.game_state.read(&fixture(index), live_crop(), Some(sequence), Some(sequence as f64 * 0.5), None);
        let expected = if sequence == 3 { json!(5210) } else { Value::Null };
        assert_eq!(result["hull_current"], expected, "frame {sequence}");
    }
    assert_eq!(result["energy_current"], 819);
    assert_eq!(result["calibration"]["input_authorized"], false);
    let mut image = fixture(9);
    black(&mut image, (147, 132, 338, 153));
    let result = reader.game_state.read(&image, live_crop(), Some(4), Some(2.0), None);
    assert_eq!(result["hull_current"], 5210);
    assert!(result["energy_current"].is_null(), "{result:?}");
}

#[test]
fn missing_slash_or_leading_digit_is_not_a_smaller_value() {
    let reader = recognizer();
    for area in [(237, 108, 245, 121), (166, 108, 181, 122)] {
        let mut image = fixture(7);
        black(&mut image, area);
        let result = reader.game_state.reader.read_display_bars(&image).unwrap();
        assert!(result["hull_current"].is_null(), "{area:?}: {result:?}");
        assert_eq!(result["energy_current"], 772, "{area:?}");
    }
}
