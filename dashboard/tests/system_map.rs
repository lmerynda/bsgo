//! The sector map's coordinates: the live capture in Gemino (2026-12-22, 3840 x 2160, HUD 1.51) and
//! lines drawn in the game's own font at that size and at HUD 0.72's.

use bsgo::fixtures;
use bsgo::pil::{self, Filter};
use bsgo::system_map::{coordinates, shown};
use image::{Rgb, RgbImage};

fn gemino() -> RgbImage {
    let mut frame = RgbImage::new(3840, 2160);
    pil::paste(&mut frame, &fixtures::image("dashboard/assets/data/system-map/gemino-3840-at-1200-1940.png"), 1200, 1940);
    frame
}

#[test]
fn the_gemino_farm_spot_is_read_at_4k_and_in_smaller_windows() {
    let frame = gemino();
    assert_eq!(coordinates(&frame), Some([85.8, 56.1, 0.0]));
    // The same map in a 2560 x 1440 and a 1920 x 1080 window.
    for (width, height) in [(2560, 1440), (1920, 1080)] {
        assert_eq!(coordinates(&pil::resize_rgb(&frame, width, height, Filter::Bilinear)), Some([85.8, 56.1, 0.0]), "{width}");
    }
}

/// Line `row` of strings.png at the bottom centre of a 2560 x 1440 frame; `small`: at HUD 0.72.
fn drawn(row: i64, small: bool) -> RgbImage {
    let sheet = fixtures::image("dashboard/assets/data/system-map/strings.png");
    let (left, right) = if small { (390, 600) } else { (0, 390) };
    let mut frame = RgbImage::from_pixel(2560, 1440, Rgb([16, 16, 16]));
    let part = pil::crop(&sheet, left, row * 60, right, row * 60 + 60);
    pil::paste(&mut frame, &part, 1280 - (right - left) / 2, 1350);
    frame
}

#[test]
fn negative_large_and_zero_coordinates_are_read_at_both_sizes() {
    let lines = [[-102.7, 34.9, -13.8], [73.8, -69.1, 0.8], [60.5, -94.0, 16.0], [0.0, 0.0, 0.0],
                 [-0.4, 111.1, 7.7], [23.4, 56.7, 89.0], [-98.2, -47.3, -6.5], [9.9, -3.6, 2.1]];
    for (row, line) in lines.into_iter().enumerate() {
        for small in [false, true] {
            assert_eq!(coordinates(&drawn(row as i64, small)), Some(line), "small: {small}");
        }
    }
}

#[test]
fn a_flight_view_without_the_map_shows_no_coordinates() {
    fixtures::ensure();
    for name in ["flight-bonamist-top-bar-2560", "map-bonamist-2560"] {
        assert!(!shown(&fixtures::image(&format!("tools/offline-bot/tests/fixtures/galaxy_map/{name}.png"))), "{name}");
    }
    let mut hud = RgbImage::new(2560, 1440);
    let bottom = fixtures::image("dashboard/assets/data/flight-bottom-hud-072-2560.png");
    pil::paste(&mut hud, &bottom, (2560 - bottom.width() as i64) / 2, 1440 - bottom.height() as i64);
    assert!(!shown(&hud));
}
