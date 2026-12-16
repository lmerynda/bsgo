//! The own ship's hull ratio read off real 2560 x 1440 captures (large HUD at 1.0).

use bsgo::large_hud_reader::LargeHudReader;
use bsgo::pil;
use image::RgbImage;

fn frame(name: &str) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/hull").join(name);
    let crop = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8();
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &crop, 100, 80);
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
