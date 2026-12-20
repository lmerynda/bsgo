//! The own ship's hull ratio read off real 2560 x 1440 captures (large HUD at 1.0).

use bsgo::hud_scale::ScaledHudReader;
use bsgo::large_hud_reader::LargeHudReader;
use bsgo::pil;
use image::RgbImage;

fn frame(name: &str) -> RgbImage {
    placed(name, (100, 80))
}

fn placed(name: &str, at: (i64, i64)) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/hull").join(name);
    let crop = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8();
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &crop, at.0, at.1);
    image
}

#[test]
fn a_damaged_hull_with_a_leading_4_reads() {
    // Live 2026-12-15 in Hatir: a leading 4 reached the box's edge and every read after a hit
    // was rejected as clipped, so the threat guard saw no hull and a retreat never moved.
    let reader = LargeHudReader::new();
    for (name, current) in [("hull-4334-of-5005.png", 4334), ("hull-4596-of-5005.png", 4596), ("hull-4962-of-5005.png", 4962)] {
        let (value, maximum, reason, _, _) = reader.hull(&frame(name));
        assert_eq!((value, maximum, reason), (Some(current), Some(5005), None), "{name}");
    }
}

#[test]
fn no_hull_text_reads_as_nothing() {
    let (value, maximum, reason, _, _) = LargeHudReader::new().hull(&RgbImage::new(2560, 1440));
    assert_eq!((value, maximum, reason), (None, None, Some("hull_ratio_geometry_incomplete")));
}

#[test]
fn a_nearly_lost_and_a_lost_hull_read_at_a_scaled_hud() {
    // Live 2026-12-20 in Hatir at HUD scale 0.87: 609 as the escape jump was ordered, 0 under the
    // recovery dialog 12 s later. Travel ends as destroyed on that 0.
    for (name, current) in [("hud087-609-of-5005.png", 609), ("hud087-0-of-5005.png", 0)] {
        let read = ScaledHudReader::default().read(&placed(name, (90, 66)), 0.8704);
        assert_eq!((read["hull_current"].as_i64(), read["hull_max"].as_i64()), (Some(current), Some(5005)), "{name}");
    }
}
