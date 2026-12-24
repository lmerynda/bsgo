//! test_sector.py on the same frames and learnt glyphs.

use bsgo::sector::{font_path, read_sector};
use bsgo::np::Mask;
use image::{Rgb, RgbImage};
use serde_json::Value;

/// A frame with `words` drawn from the learnt glyphs at the top bar's place (4K px), a red
/// outpost line after a wide gap, and a white date further on.
fn label(words: &[&str]) -> RgbImage {
    let (gap, space) = (5u32, 12u32);
    let glyphs: Value = serde_json::from_str(&std::fs::read_to_string(font_path()).unwrap()).unwrap();
    let mut frame = RgbImage::from_pixel(3840, 2160, Rgb([8, 8, 8]));
    let mut x = 27u32;
    for (w, word) in words.iter().enumerate() {
        if w > 0 {
            x += space - gap;
        }
        for char in word.chars() {
            let rows = Mask::from_json_rows(&glyphs["glyphs"][char.to_string()][0]);
            let top = 26 + (16 - rows.height as u32);
            for y in 0..rows.height {
                for dx in 0..rows.width {
                    if rows.get(y, dx) {
                        frame.put_pixel(x + dx as u32, top + y as u32, Rgb([255, 255, 255]));
                    }
                }
            }
            x += rows.width as u32 + gap;
        }
    }
    for y in 28..42 {
        for dx in 20..400 {
            frame.put_pixel(x + dx, y, Rgb([200, 40, 50])); // the red outpost line: no white
        }
        for dx in 500..520 {
            frame.put_pixel(x + dx, y, Rgb([255, 255, 255])); // the date, after the wide gap
        }
    }
    frame
}

#[test]
fn sector_names_read_with_their_space_and_stop_at_the_red_line() {
    assert_eq!(read_sector(&label(&["HATIR"]), None).as_deref(), Some("HATIR"));
    assert_eq!(read_sector(&label(&["276", "EXRUN"]), None).as_deref(), Some("276 EXRUN"));
}

#[test]
fn a_1080_top_bar_reads_its_8_px_letters() {
    let frame = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/hud_scale/nov24-1920-hud-076-hull-and-platform-card.png");
    assert_eq!(read_sector(&frame, None).as_deref(), Some("51 BONAMIST"));
}

#[test]
fn a_label_tinted_by_a_red_nebula_reads() {
    let frame = bsgo::fixtures::image("tools/offline-bot/tests/fixtures/galaxy_map/flight-bonamist-top-bar-2560.png");
    assert_eq!(read_sector(&frame, None).as_deref(), Some("51 BONAMIST"));
}

#[test]
fn no_label_reads_none() {
    assert_eq!(read_sector(&RgbImage::new(3840, 2160), None), None);
}

#[test]
fn a_small_hud_top_bar_reads_letters_one_column_apart() {
    // Live 2026-12-16 at HUD 0.72 on 1440: HATIR's A and T stand one empty column apart, were
    // joined as one glyph, and the jump and the ship change read "MOS?E??" and "N?I?".
    let top = bsgo::fixtures::image("dashboard/assets/data/sector-hatir-hud-072-top-bar-2560.png");
    let mut frame = RgbImage::from_pixel(2560, 1440, Rgb([0, 0, 0]));
    bsgo::pil::paste(&mut frame, &top, 0, 0);
    assert_eq!(read_sector(&frame, None).as_deref(), Some("HATIR"));
}

#[test]
fn spectris_reads_whole_and_as_itself() {
    // Live 2026-12-24 at 4K: without a learnt P and C it read "?REOTRI?", matched no sector, and
    // travel jumped from Spectris to Spectris, then waited 150 s for another name (jump_timeout).
    let top = bsgo::fixtures::image("dashboard/assets/data/sector-spectris-top-bar-3840.png");
    let mut frame = RgbImage::from_pixel(3840, 2160, Rgb([0, 0, 0]));
    bsgo::pil::paste(&mut frame, &top, 0, 0);
    let read = read_sector(&frame, None);
    assert_eq!(read.as_deref(), Some("SPECTRIS"));
    assert_eq!(bsgo::galaxy_map::known_sector(read.as_deref()), Some("SPECTRIS"));
}
