//! The landing banner after a jump ("PERFORM ANY ACTION TO ENTER THE SECTOR", its countdown), read
//! on crops of live 2026-12-24 frames pasted where they were taken.

use bsgo::sector::entering_banner;
use image::RgbImage;

fn frame(crop: &str) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/station").join(crop);
    let crop = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8();
    let mut frame = RgbImage::new(3840, 2160);
    image::imageops::replace(&mut frame, &crop, 1300, 420);
    frame
}

#[test]
fn the_banner_a_jump_lands_with_reads_and_flight_does_not() {
    assert!(entering_banner(&frame("entering-banner-3840-at-1300-420.png")), "Gemino landing, 00:09 left");
    assert!(!entering_banner(&frame("no-banner-gemino-3840-at-1300-420.png")), "Gemino in flight, labels and the outpost");
    assert!(!entering_banner(&RgbImage::new(3840, 2160)), "an empty frame");
    assert!(!entering_banner(&RgbImage::new(0, 0)), "no frame at all");
}

#[test]
fn the_banner_reads_by_the_frame_height_at_another_size() {
    let small = image::imageops::resize(&frame("entering-banner-3840-at-1300-420.png"), 2560, 1440, image::imageops::FilterType::Triangle);
    assert!(entering_banner(&small));
}
