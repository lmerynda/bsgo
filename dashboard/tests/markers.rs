//! test_spectris_vision.py's MarkerTests and test_factions.py on the same fixtures.

use bsgo::factions::enemy_markers;
use bsgo::hud_scale::ScaledFont;
use bsgo::np::Mask;
use bsgo::pil;
use bsgo::spectris_vision::{self as vision, Colour, Marker};
use image::{Rgb, RgbImage};
use serde_json::{Map, Value, json};

const SCALE: f64 = 1.1357;

fn image(name: &str) -> RgbImage {
    bsgo::fixtures::image(&format!("tools/offline-bot/tests/fixtures/hud_scale/{name}"))
}

fn plain(markers: &[Marker]) -> Value {
    Value::Array(markers.iter().map(Marker::plain).collect())
}

fn distances(markers: &[Marker]) -> Vec<i64> {
    markers.iter().map(|m| m.distance).collect()
}

fn near(markers: &[Marker], distance: i64, (x, y): (i64, i64), within: i64) {
    let found = markers.iter().find(|m| m.distance == distance).unwrap_or_else(|| panic!("{distance} not in {:?}", distances(markers)));
    assert!((found.x - x).abs() + (found.y - y).abs() < within, "{distance} at ({}, {})", found.x, found.y);
}

#[test]
fn drone_labels_read_as_distances_with_the_icon_above() {
    let markers = vision::hostile_markers(&image("oct29-windowed-drone-markers.png"), SCALE, None, Colour::Yellow, None);
    for (distance, at) in [(2902, (1352, 1215)), (2729, (1269, 1289)), (2864, (1551, 1341)), (2394, (1680, 1633))] {
        near(&markers, distance, at, 4);
    }
}

#[test]
fn a_faint_icon_still_marks_a_drone() {
    let mut frame = image("oct29-windowed-drone-markers.png");
    for y in 1601..1640 {
        for x in 1636..1726 {
            let p = frame.get_pixel(x, y).0;
            frame.put_pixel(x, y, Rgb(p.map(|v| (v as f64 * 0.89) as u8)));
        }
    }
    assert!(distances(&vision::hostile_markers(&frame, SCALE, None, Colour::Yellow, None)).contains(&2394));
}

#[test]
fn neither_the_selected_platform_nor_its_name_is_offered() {
    let markers = vision::hostile_markers(&image("oct29-windowed-platform-selected.png"), SCALE, None, Colour::Yellow, None);
    assert!(!distances(&markers).contains(&2617));
    assert!(!markers.iter().any(|m| (1370..=1400).contains(&m.label.unwrap().1)), "nothing on the name's row");
    assert!(distances(&markers).contains(&2487));
}

#[test]
fn the_live_3915_label_with_a_rock_on_its_5_is_not_read_as_391() {
    let frame = image("oct30-4k-yellow-3915-rock-on-digit.png");
    assert!(!distances(&vision::colour_markers(&frame, 1.2972, Colour::Yellow, None)).contains(&391));
}

#[test]
fn a_label_spoiled_by_scenery_against_a_digit_is_dropped_not_cut_short() {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/scaled-hud-font.json");
    let font_data: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let glyphs = font_data["sets"].as_array().unwrap().iter()
        .find(|s| s["name"].as_str().unwrap().starts_with("marker-label")).unwrap()["glyphs"].clone();
    let label = |blob: bool| {
        let mut mask = Mask::new(120, 30);
        let mut x = 10;
        for char in "3915".chars() {
            let rows = Mask::from_json_rows(&glyphs[char.to_string()][0]);
            for y in 0..rows.height {
                for dx in 0..rows.width {
                    mask.set(5 + y, x + dx, rows.get(y, dx));
                }
            }
            x += rows.width + 3;
        }
        if blob {
            mask.fill(6, 22, x - 1, x + 14, true); // a rock touching the 5
        }
        mask
    };
    let font = ScaledFont::new(None).unwrap();
    assert_eq!(vision::labels(&label(false), 1.2972, &font).iter().map(|f| f.4).collect::<Vec<_>>(), [3915]);
    assert!(vision::labels(&label(true), 1.2972, &font).is_empty(), "unreadable, not 391");
}

fn lone_449() -> Value {
    json!([{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"}])
}

#[test]
fn a_hostile_players_blue_label_reads_with_its_distance() {
    assert_eq!(plain(&vision::colour_markers(&image("oct29-4k-hostile-player-449.png"), 1.2972, Colour::Blue, None)), lone_449());
    assert!(vision::colour_markers(&image("oct29-4k-card-before-bright-nebula.png"), 1.2972, Colour::Blue, None).is_empty(),
            "a blue nebula is not a label");
}

#[test]
fn a_blue_label_among_the_radar_controls_is_not_a_player() {
    let mut frame = image("oct29-4k-hostile-player-449.png");
    let label = pil::crop(&frame, 2470, 1262, 2570, 1306);
    pil::paste(&mut frame, &label, 1640, 1740);
    assert_eq!(plain(&vision::colour_markers(&frame, 1.2972, Colour::Blue, None)), lone_449());
}

#[test]
fn a_label_against_a_hud_panel_is_dropped_as_maybe_cut() {
    let mut frame = image("oct29-4k-hostile-player-449.png");
    let label = pil::crop(&frame, 2470, 1262, 2570, 1306);
    pil::paste(&mut frame, &label, 1152 - 25 - 15, 1600); // first digit partly under the panel
    pil::paste(&mut frame, &label, 1152 - 25 + 3, 1700); // whole, but right against the edge
    pil::paste(&mut frame, &label, 1400, 1500); // clear of every panel
    assert_eq!(plain(&vision::colour_markers(&frame, 1.2972, Colour::Blue, None)),
               json!([{"x": 2520, "y": 1284, "distance": 449, "colour": "blue"}, {"x": 1450, "y": 1522, "distance": 449, "colour": "blue"}]));
}

#[test]
fn three_digits_among_other_labels_are_not_a_near_player() {
    let mut frame = image("oct29-4k-hostile-player-449.png");
    let label = pil::crop(&frame, 2470, 1262, 2570, 1306);
    let text = pil::convert_l(&label); // the digits, not their background
    for top in [1500u32, 1500 + 21 + 2] {
        for y in 0..label.height() {
            for x in 0..label.width() {
                if text.get(x as usize, y as usize) > 60 {
                    frame.put_pixel(1400 + x, top + y, *label.get_pixel(x, y));
                }
            }
        }
    }
    assert_eq!(plain(&vision::colour_markers(&frame, 1.2972, Colour::Blue, None)), lone_449(),
               "the lone 449 counts; the touching pair does not");
}

#[test]
fn near_objects_in_gold_brackets_are_offered_at_their_icon() {
    let markers = vision::hostile_markers(&image("nov03-4k-near-brackets.png"), 1.2975, None, Colour::Yellow, None);
    for (distance, at) in [(1794, (1801, 1118)), (1705, (2416, 1131)), (2098, (2277, 1265))] {
        near(&markers, distance, at, 12);
    }
}

#[test]
fn the_selected_drones_bracket_is_not_offered() {
    let mut diagnostics = Map::new();
    let frame = image("nov03-4k-selected-drone-bracket.png");
    assert!(vision::hostile_markers(&frame, 1.2975, None, Colour::Yellow, Some(&mut diagnostics)).is_empty());
    let count = |name: &str| diagnostics[name].as_i64().unwrap();
    assert!(count("selected_bracket") > 0);
    assert_eq!(count("labels_read"), count("selected_bracket") + count("icon_missing") + count("clipped_at_hud") + count("no_click_zone"));
}

#[test]
fn blue_npcs_are_markers_when_blue_is_the_prey() {
    let frame = image("nov04-4k-gemino-blue-npcs.png");
    let markers = vision::hostile_markers(&frame, 1.2975, None, Colour::Blue, None);
    let mut read = distances(&markers);
    read.sort();
    assert_eq!(read, [1940, 2305]);
    near(&markers, 1940, (1860, 1239), 12);
    near(&markers, 2305, (1691, 1098), 12);
    assert!(vision::hostile_markers(&frame, 1.2975, None, Colour::Yellow, None).is_empty());
}

#[test]
fn gold_weapon_slots_are_not_markers() {
    let markers = vision::hostile_markers(&image("oct29-windowed-platform-slot6-on.png"), SCALE, None, Colour::Yellow, None);
    assert!(!markers.iter().any(|m| m.x as f64 > 0.73 * 2650. && m.y as f64 > 0.6 * 1883.));
}

/// The real blue '449' label of a hostile player (4K Exrun), drawn in `colour`.
fn player_label(colour: [u8; 3]) -> RgbImage {
    let mut rgb = image("oct29-4k-hostile-player-449.png");
    for p in rgb.pixels_mut() {
        if vision::blue(p.0) {
            p.0 = colour;
        }
    }
    rgb
}

fn sides(markers: &[Marker]) -> Vec<(&'static str, i64)> {
    markers.iter().map(|m| (m.colour.unwrap().name(), m.distance)).collect()
}

#[test]
fn a_blue_label_is_an_enemy() {
    assert_eq!(sides(&enemy_markers(&player_label([100, 134, 196]), 1.2972, None)), [("blue", 449)]);
}

#[test]
fn a_yellow_label_is_an_enemy() {
    assert_eq!(sides(&enemy_markers(&player_label([166, 132, 40]), 1.2972, None)), [("yellow", 449)]);
}

#[test]
fn a_label_cut_by_the_screen_edge_is_not_read() {
    let mut frame = RgbImage::new(2560, 1440);
    pil::paste(&mut frame, &image("nov17-2560-npc-3637-cut-at-right-edge.png"), 2160, 700);
    assert!(enemy_markers(&frame, 1440. / 1665., None).is_empty());
    let mut moved = RgbImage::new(2560, 1440);
    pil::paste(&mut moved, &pil::crop(&frame, 2160, 700, 2560, 960), 1900, 700);
    assert_eq!(distances(&enemy_markers(&moved, 1440. / 1665., None)), [363]);
}

#[test]
fn a_red_label_reads_but_is_never_an_enemy() {
    let red = player_label([220, 70, 70]);
    assert_eq!(distances(&vision::colour_markers(&red, 1.2972, Colour::Red, None)), [449]);
    assert!(enemy_markers(&red, 1.2972, None).is_empty());
}

#[test]
fn a_blue_chat_line_above_the_log_is_no_enemy() {
    // Live 2026-12-15 in Hatir, HUD 1.0: "Sector Update: 227 Gemino upgraded to Level 1", the
    // chat's top line, read as a blue enemy at 227 m and ended a mining run.
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/combat-log/chat-sector-update-227-2560.png");
    let line = image::open(&path).unwrap().to_rgb8();
    let mut frame = RgbImage::new(2560, 1440);
    pil::paste(&mut frame, &line, 0, 880);
    assert_eq!(distances(&enemy_markers(&frame, 1.0, None)), Vec::<i64>::new());
}
