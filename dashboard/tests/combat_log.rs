//! test_combat_log.py's cases on the same captures: the reader on real lines and tab rows, and
//! RewardLog counting each line once. The cases that resize captures with LANCZOS
//! (OtherSizesTests.test_a_hud_at_another_factor...) are replayed in combat_log_parity.rs.

use bsgo::combat_log::{RewardLog, Words, active_tab, combat_log_tab_point, rammed, read_rewards};
use bsgo::pil;
use image::{Rgb, RgbImage};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn data(name: &str) -> RgbImage {
    let path = bsgo::fixtures::repo_root().join("dashboard/assets/data/combat-log").join(name);
    image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8()
}

fn frame_at(sample: &str, size: (u32, u32), top: i64) -> RgbImage {
    let mut canvas = RgbImage::new(size.0, size.1);
    pil::paste(&mut canvas, &data(sample), 105, top);
    canvas
}

fn frame(sample: &str) -> RgbImage {
    frame_at(sample, (3840, 2160), 1480)
}

fn black() -> RgbImage {
    RgbImage::new(3840, 2160)
}

/// A rectangle of one colour, `canvas.paste(colour, box)`.
fn fill(canvas: &mut RgbImage, colour: [u8; 3], (x0, y0, x1, y1): (u32, u32, u32, u32)) {
    for y in y0..y1 {
        for x in x0..x1 {
            canvas.put_pixel(x, y, Rgb(colour));
        }
    }
}

/// support.ChatScreen: a 4K frame with the real tab row, and reward lines at the log's place
/// unless the Wing tab shows.
fn chat(tab: &str, paid: &[&str]) -> RgbImage {
    let mut canvas = black();
    pil::paste(&mut canvas, &data(&format!("tabs-{tab}.png")), 0, 2020);
    if tab != "wing" {
        for (index, name) in paid.iter().enumerate() {
            pil::paste(&mut canvas, &data(name), 105, 1700 + 36 * index as i64);
        }
    }
    canvas
}

fn read(image: &RgbImage, scale: Option<f64>) -> Vec<(Option<String>, i64)> {
    read_rewards(image, scale).into_iter().map(|l| (l.item, l.amount)).collect()
}

fn named(item: &str, amount: i64) -> Vec<(Option<String>, i64)> {
    vec![(Some(item.to_string()), amount)]
}

#[test]
fn reads_amount_and_item_of_each_real_line() {
    for (sample, item, amount) in [("yield-tylium-7873.png", "Tylium", 7873), ("yield-titanium-13142.png", "Titanium", 13142),
                                   ("line-water-2834.png", "Water", 2834), ("line-titanium-8826.png", "Titanium", 8826),
                                   ("line-cubits-144.png", "Cubits", 144), ("line-cubits-118.png", "Cubits", 118)] {
        assert_eq!(read(&frame(sample), None), named(item, amount), "{sample}");
    }
}

#[test]
fn a_water_line_reads_as_water_wherever_it_sits_in_the_2560_log() {
    for (sample, amount) in [("line-water-2075-2560.png", 2075), ("line-water-1599-2560.png", 1599)] {
        let line = data(sample);
        for height in 0..40 {
            let mut canvas = RgbImage::new(2560, 1440);
            pil::paste(&mut canvas, &line, 81, 976 + height);
            assert_eq!(read(&canvas, Some(1.)), named("Water", amount), "{sample} at {height}");
        }
    }
}

#[test]
fn damage_lines_and_an_empty_log_are_no_reward() {
    assert!(read_rewards(&frame("damage-digits.png"), None).is_empty());
    assert!(read_rewards(&black(), None).is_empty());
}

#[test]
fn an_unknown_glyph_in_the_amount_is_not_guessed() {
    let mut image = frame("yield-tylium-7873.png");
    fill(&mut image, [255, 255, 255], (105 + 60, 1480 + 362, 105 + 74, 1480 + 382));
    assert!(read_rewards(&image, None).is_empty());
}

#[test]
fn the_tab_showing_is_read_off_the_real_row() {
    assert_eq!(active_tab(&chat("wing", &[]), None), Some("wing"));
    assert_eq!(active_tab(&chat("combat-log", &[]), None), Some("combat_log"));
    assert_eq!(active_tab(&black(), None), None, "no chat: nothing to click");
}

fn ram_frame() -> RgbImage {
    let mut canvas = RgbImage::new(2560, 1440);
    pil::paste(&mut canvas, &data("ram-asteroid-2462-2560.png"), 70, 986);
    canvas
}

#[test]
fn a_red_asteroid_line_last_in_the_log_is_a_ram() {
    assert!(rammed(&ram_frame(), Some(0.866)));
}

#[test]
fn a_ram_line_under_newer_scan_and_damage_dealt_lines_is_still_a_ram() {
    // Live 2026-12-15 in Hatir's red nebula, HUD 1.0: seven blue and white lines under it.
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &data("ram-asteroid-2290-under-scans-2560.png"), 0, 880);
    assert!(rammed(&image, Some(1.0)));
}

#[test]
fn a_ram_line_over_a_lit_rock_is_a_ram() {
    // Live 2026-12-15 in Hatir, HUD 1.0: a sunlit rock behind the log ran its lines together.
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &data("ram-asteroid-2741-over-a-lit-rock-2560.png"), 0, 880);
    assert!(rammed(&image, Some(1.0)));
}

#[test]
fn a_ram_line_over_the_chat_frame_is_a_ram() {
    // Live 2026-12-15 in Hatir, HUD 1.0: the input box's red frame under the newest line.
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &data("ram-asteroid-2467-over-the-chat-frame-2560.png"), 0, 880);
    assert!(rammed(&image, Some(1.0)));
}

#[test]
fn a_ram_line_beside_the_log_border_and_over_the_chat_frame_is_a_ram() {
    // Live 2026-12-15 in Hatir: the log box's red left border ran down every row and the chat
    // frame's bits came last; "Asteroid deals 2801" went unread and the run ended under attack.
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &data("ram-asteroid-2801-beside-the-log-border-2560.png"), 0, 880);
    assert!(rammed(&image, Some(0.866)));
    // The border and frame alone, the line gone: nothing.
    fill(&mut image, [0, 0, 0], (78, 1262, 660, 1300));
    assert!(!rammed(&image, Some(0.866)));
}

#[test]
fn a_ram_line_under_a_newer_red_line_or_no_log_is_not() {
    // The newer red line is damage taken from something else: the same line, its first word gone.
    let log = data("ram-asteroid-2462-2560.png");
    let (row, (w, h)) = (24i64, (log.width() as i64, log.height() as i64));
    let mut other = pil::crop(&log, 0, h - row - 12, w, h - 12);
    fill(&mut other, [0, 0, 0], (0, 0, 90, row as u32));
    let mut scrolled = RgbImage::new(w as u32, h as u32);
    pil::paste(&mut scrolled, &pil::crop(&log, 0, row, w, h), 0, 0);
    pil::paste(&mut scrolled, &other, 0, h - row - 12);
    let mut image = RgbImage::new(2560, 1440);
    pil::paste(&mut image, &scrolled, 70, 986);
    assert!(!rammed(&image, Some(0.866)));
    assert!(!rammed(&RgbImage::new(2560, 1440), Some(0.866)));
}

#[test]
fn the_other_red_words_are_no_asteroid() {
    let mut image = ram_frame();
    fill(&mut image, [0, 0, 0], (70, 1288, 160, 1322));
    assert!(!rammed(&image, Some(0.866)));
}

#[test]
fn a_real_log_at_a_hud_of_1_01_reads_both_reward_lines_at_either_measured_factor() {
    let mut canvas = RgbImage::new(2560, 1440);
    pil::paste(&mut canvas, &data("log-2560-hud101-cubits-102-titanium-247.png"), 82, 911);
    for scale in [1.0099, 1.0165] {
        let mut want = named("Cubits", 102);
        want.extend(named("Titanium", 247));
        assert_eq!(read(&canvas, Some(scale)), want, "{scale}");
    }
}

#[test]
fn the_tab_row_of_a_real_2560_frame_reads_at_its_measured_factor() {
    let mut canvas = RgbImage::new(2560, 1440);
    let row = data("tabs-system-2560.png");
    pil::paste(&mut canvas, &row, 0, 1440 - row.height() as i64);
    assert_eq!(active_tab(&canvas, Some(0.8657)), Some("system"));
    assert_eq!(combat_log_tab_point(&canvas, Some(0.8657)), (525, 1367));
}

/// A scratch folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let path = std::env::temp_dir().join(format!("bsgo-rewards-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn rows(&self) -> Vec<Value> {
        std::fs::read_to_string(self.0.join("rewards.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn totals(log: &RewardLog) -> Vec<(Option<&str>, i64)> {
    log.totals.iter().map(|(item, amount)| (item.as_deref(), *amount)).collect()
}

fn no_words() -> &'static Words {
    Box::leak(Box::new(Vec::new()))
}

/// Lines stacked 36 px apart from `top`.
fn stacked(names: &[&str], top: i64) -> RgbImage {
    let mut canvas = black();
    for (index, name) in names.iter().enumerate() {
        pil::paste(&mut canvas, &data(name), 105, top + 36 * index as i64);
    }
    canvas
}

#[test]
fn a_tab_unread_at_the_start_is_switched_once_it_reads() {
    let scratch = Scratch::new();
    let frames = [black(), chat("wing", &[]), chat("wing", &[])];
    let clicks = Arc::new(Mutex::new(Vec::new()));
    let mut log = RewardLog::new(&scratch.0, 0.5);
    let recorded = clicks.clone();
    let mut click = move |x, y| { recorded.lock().unwrap().push((x, y)); Ok(()) };
    log.switch(&mut || Ok(Some(frames[0].clone())), &mut click, 0.5);
    assert!(clicks.lock().unwrap().is_empty(), "no tab read: nothing to click yet");
    log.ensure(&mut || Ok(Some(frames[0].clone())), &mut click);
    assert!(clicks.lock().unwrap().is_empty(), "still unread");
    log.ensure(&mut || Ok(Some(frames[1].clone())), &mut click);
    assert_eq!(*clicks.lock().unwrap(), vec![combat_log_tab_point(&frames[1], log.hud_scale())]);
    log.ensure(&mut || Ok(Some(frames[2].clone())), &mut click);
    assert_eq!(clicks.lock().unwrap().len(), 1, "switched once: a tab the player picks later stays");
}

#[test]
fn a_line_counts_once_as_it_scrolls_up() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    for top in [1600, 1564, 1528] {
        log.see(&frame_at("line-water-2834.png", (3840, 2160), top), None);
    }
    assert_eq!(totals(&log), [(Some("Water"), 2834)]);
}

#[test]
fn the_same_amount_again_lower_down_is_a_new_rock() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1528), None);
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), None);
    assert_eq!(totals(&log), [(Some("Water"), 2 * 2834)]);
}

#[test]
fn a_frame_taken_before_the_newest_one_read_counts_nothing() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), Some(1.));
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1564), Some(3.));
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), Some(2.));
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1528), Some(4.));
    assert_eq!(totals(&log), [(Some("Water"), 2834)]);
}

#[test]
fn a_line_whose_name_does_not_read_on_one_frame_is_not_a_new_rock() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), None);
    let words = log.words;
    log.words = no_words();
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1564), None);
    log.words = words;
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1528), None);
    assert_eq!(log.lines, 1);
    assert_eq!(totals(&log), [(Some("Water"), 2834)]);
}

#[test]
fn a_line_hidden_for_a_while_is_not_a_new_rock_when_it_shows_again() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), None);
    log.see(&black(), None);
    log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), None);
    assert_eq!(log.lines, 1);
    assert_eq!(totals(&log), [(Some("Water"), 2834)]);
}

#[test]
fn a_top_line_that_reads_differently_does_not_count_the_lines_under_it_again() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&stacked(&["line-cubits-118.png", "line-titanium-8826.png", "line-water-2834.png"], 1528), None);
    log.see(&stacked(&["line-cubits-144.png", "line-titanium-8826.png", "line-water-2834.png"], 1528), None);
    log.see(&stacked(&["line-titanium-8826.png", "line-water-2834.png", "line-water-2834.png"], 1492), None);
    assert_eq!(totals(&log), [(Some("Cubits"), 118), (Some("Titanium"), 8826), (Some("Water"), 2 * 2834)],
               "the second 2834, under the first, is a new rock");
}

#[test]
fn a_newest_line_missing_from_one_frame_is_not_a_new_rock_when_it_reads_again() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&stacked(&["line-titanium-8826.png", "line-water-2834.png"], 1528), None);
    log.see(&stacked(&["line-titanium-8826.png"], 1528), None);
    log.see(&stacked(&["line-titanium-8826.png", "line-water-2834.png"], 1528), None);
    log.see(&stacked(&["line-titanium-8826.png", "line-water-2834.png", "line-cubits-118.png"], 1492), None);
    assert_eq!(totals(&log), [(Some("Titanium"), 8826), (Some("Water"), 2834), (Some("Cubits"), 118)]);
}

#[test]
fn a_line_read_at_a_slightly_different_hud_factor_is_not_a_new_rock() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    let mut factors = [1.2972, 1.2972, 1.2990, 1.2950, 1.2990].into_iter();
    log.detect = Box::new(move |_| factors.next());
    log.remeasure = 0.;
    log.see(&black(), None);
    for _ in 0..4 {
        log.see(&frame_at("line-water-2834.png", (3840, 2160), 1600), None);
    }
    assert_eq!(log.lines, 1);
}

#[test]
fn what_the_log_showed_before_the_run_is_not_counted() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&frame("line-water-2834.png"), None);
    log.see(&frame("line-water-2834.png"), None);
    assert_eq!(log.lines, 0);
}

#[test]
fn nothing_is_read_while_another_tab_shows_and_that_is_on_record() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    let paid = ["line-water-2834.png"];
    log.see(&chat("combat-log", &paid), None);
    log.see(&chat("wing", &paid), None);
    assert_eq!(log.summary(None)["tab_left"], 1);
    log.see(&chat("combat-log", &paid), None);
    assert_eq!(log.lines, 0, "the line shown again when the tab came back is an old one");
}

#[test]
fn a_rock_whose_colour_misread_takes_the_line_it_paid() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    log.see(&frame("line-water-2834.png"), None);
    assert_eq!(log.claim(Some("Tylium"), 120.).unwrap().item.as_deref(), Some("Water"));
    assert!(log.claim(Some("Tylium"), 120.).is_none());
}

#[test]
fn a_line_no_rock_took_within_its_time_is_not_taken() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.see(&black(), None);
    let now = Arc::new(Mutex::new(1000.));
    let clock = now.clone();
    log.clock = Box::new(move || *clock.lock().unwrap());
    log.see(&frame("line-water-2834.png"), None);
    *now.lock().unwrap() = 1121.;
    assert!(log.claim(Some("Water"), 120.).is_none());
}

#[test]
fn a_name_not_known_yet_still_counts_and_its_picture_is_kept() {
    let scratch = Scratch::new();
    let mut log = RewardLog::new(&scratch.0, 0.5);
    log.words = no_words();
    log.see(&black(), None);
    log.see(&frame("line-water-2834.png"), None);
    assert_eq!(totals(&log), [(None, 2834)]);
    let amounts: Vec<i64> = scratch.rows().iter().filter_map(|r| r.get("amount").and_then(Value::as_i64)).collect();
    assert_eq!(amounts, [2834]);
    let pictures = std::fs::read_dir(scratch.0.join("reward-lines")).unwrap()
        .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "png")).count();
    assert_eq!(pictures, 1);
    assert_eq!(log.summary(None)["totals"], serde_json::json!({"None": 2834}));
}

#[test]
fn a_real_4k_log_at_a_hud_of_1_51_reads_every_reward_line_at_each_measured_factor() {
    // Live 2026-12-23 in Gemino, 4 hours: no Cubits line was named, so today's Cubits stayed 0, and
    // the 5 every payout there starts with read only at some factors.
    let mut canvas = black();
    pil::paste(&mut canvas, &data("log-3840-hud151-cubits-520.png"), 122, 1478);
    for scale in [1.5124, 1.5137, 1.5189, 1.5206, 1.5269] {
        let paid = read(&canvas, Some(scale));
        assert_eq!(paid.iter().map(|(_, amount)| *amount).collect::<Vec<_>>(), [520, 24, 20, 10, 3, 154], "{scale}");
        assert_eq!(paid[0].0.as_deref(), Some("Cubits"), "{scale}");
        assert_eq!(paid[5].0.as_deref(), Some("Titanium"), "{scale}");
        assert!(paid.iter().enumerate().all(|(i, (item, _))| [0, 5].contains(&i) || item.is_none()), "{scale}: {paid:?}");
    }
}
