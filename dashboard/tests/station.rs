//! The docked station buttons placed off the bar's own size, on real 2560 x 1440 captures.

use bsgo::station::{Anchor, HANGAR, bar_scale, hangar_open, point};
use image::RgbImage;

/// The bottom 200 rows of a capture, back at the bottom of a 2560 x 1440 frame.
fn bottom(name: &str) -> RgbImage {
    let strip = bsgo::fixtures::image(&format!("dashboard/assets/data/{name}"));
    let mut frame = RgbImage::new(2560, 1440);
    bsgo::pil::paste(&mut frame, &strip, 0, 1240);
    frame
}

#[test]
fn the_hangar_button_is_found_at_a_small_hud() {
    // Live 2026-12-16 at HUD 0.72: the height rule put HANGAR at (735, 1363), beside the
    // button, and ship_change ended hangar_not_opened. The button's centre is near (883, 1380).
    let frame = bottom("station-bar-hud-072-2560.png");
    let (x, y) = point(&frame, HANGAR, Anchor::Bottom, None);
    assert!((x - 883).abs() <= 8 && (y - 1382).abs() <= 8, "({x}, {y})");
}

#[test]
fn the_bar_at_hud_1_gives_the_height_rule_scale() {
    let scale = bar_scale(&bottom("station-bar-hud-100-2560.png")).unwrap();
    assert!((scale - 1440.0 / 1665.0).abs() < 0.005, "{scale}");
}

#[test]
fn in_flight_there_is_no_bar() {
    assert_eq!(bar_scale(&bottom("flight-bottom-hud-072-2560.png")), None);
    assert_eq!(bar_scale(&RgbImage::new(2560, 1440)), None);
}

#[test]
fn an_open_hangar_reads_open_at_a_small_hud() {
    // Live 2026-12-16 at HUD 0.72: the scrollbar's second rail filled a third of its box and the
    // open hangar read shut (hangar_not_opened).
    let panel = bsgo::fixtures::image("dashboard/assets/data/hangar-open-fenrir-hud-072-2560-at-600-330.png");
    let mut frame = RgbImage::new(2560, 1440);
    bsgo::pil::paste(&mut frame, &panel, 600, 330);
    assert!(hangar_open(Some(&frame), None));
    assert!(!hangar_open(Some(&bottom("station-bar-hud-072-2560.png")), None), "the bar alone is no hangar");
}
