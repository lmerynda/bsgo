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
fn in_flight_at_4k_the_experience_bar_is_no_bar() {
    // Live 2026-12-25: the experience bar's segments read as a bar at 1.41 and ship_change's
    // first hover fell off the frame. The strip is that frame's bottom 120 rows.
    let strip = bsgo::fixtures::image("dashboard/assets/data/flight-bottom-xp-bar-4k.png");
    let mut frame = RgbImage::new(3840, 2160);
    bsgo::pil::paste(&mut frame, &strip, 0, 2040);
    assert_eq!(bar_scale(&frame), None);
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

#[test]
fn the_fenrirs_name_is_known_from_the_other_ships() {
    let frame = |name: &str, y: i64| {
        let mut frame = RgbImage::new(2560, 1440);
        bsgo::pil::paste(&mut frame, &bsgo::fixtures::image(&format!("dashboard/assets/data/{name}.png")), 600, y);
        frame
    };
    let score = |image: &RgbImage| bsgo::station::name_score(image, "Fenrir", Some(0.6304), &bsgo::station::names()).unwrap();
    assert!(score(&frame("hangar-open-fenrir-hud-072-2560-at-600-330", 330)) >= bsgo::station::NAME_MATCH);
    for other in ["hangar-name-hel-hud-072-2560-at-600-340", "hangar-name-nidhogg-hud-072-2560-at-600-340"] {
        assert!(score(&frame(other, 340)) < bsgo::station::NAME_MATCH - bsgo::station::NAME_LEAD, "{other}");
    }
}

#[test]
fn the_clearly_best_slot_is_taken_below_the_full_match() {
    use bsgo::station::clear_best;
    assert_eq!(clear_best(&[0.27, 0.57, 0.64, 0.80, 0.54]), Some(3));
    assert_eq!(clear_best(&[0.27, 0.75, 0.70]), None, "no clear lead");
    assert_eq!(clear_best(&[0.6, 0.65]), None, "too low");
    assert_eq!(clear_best(&[0.8]), Some(0), "one slot leads nothing");
    assert_eq!(clear_best(&[]), None);
}

#[test]
fn a_small_hud_ship_name_fits_its_own_learnt_name_best() {
    // Live 2026-12-16 at HUD 0.72 (bar scale 0.630): "Advanced Hel" scored 0.43 against its own
    // learnt crop and the ship change clicked past it.
    let frame = |name: &str| {
        let part = bsgo::fixtures::image(&format!("dashboard/assets/data/{name}"));
        let mut frame = RgbImage::new(2560, 1440);
        bsgo::pil::paste(&mut frame, &part, 600, 340);
        frame
    };
    let names = bsgo::station::names();
    let score = |image: &RgbImage, ship: &str| bsgo::station::name_score(image, ship, Some(0.6304), &names).unwrap();
    let hel = frame("hangar-name-hel-hud-072-2560-at-600-340.png");
    let nidhogg = frame("hangar-name-nidhogg-hud-072-2560-at-600-340.png");
    assert!(score(&hel, "Hel") >= bsgo::station::NAME_BEST, "{}", score(&hel, "Hel"));
    assert!(score(&nidhogg, "Nidhogg") >= bsgo::station::NAME_BEST, "{}", score(&nidhogg, "Nidhogg"));
    assert!(score(&hel, "Hel") - score(&nidhogg, "Hel") >= bsgo::station::NAME_LEAD);
    assert!(score(&hel, "Nidhogg") < score(&hel, "Hel") && score(&nidhogg, "Hel") < score(&nidhogg, "Nidhogg"));
}

#[test]
fn a_red_nebula_behind_the_radar_is_not_the_station_bar() {
    // Live 2026-12-24 in Spectris: the nebula filled 0.68 of the bar's box and a travel that had
    // arrived ended as docked. The hull card says the ship is in flight.
    let part = |name: &str| bsgo::fixtures::image(&format!("dashboard/assets/data/{name}.png"));
    let mut frame = RgbImage::new(3840, 2160);
    bsgo::pil::paste(&mut frame, &part("flight-spectris-bottom-3840-at-1300-1960"), 1300, 1960);
    bsgo::pil::paste(&mut frame, &part("flight-spectris-hull-3840-at-40-120"), 40, 120);
    let bar = bsgo::station::red_share(&bsgo::station::crop(&frame, bsgo::station::BAR, Anchor::Bottom, None));
    assert!(bar >= bsgo::station::BAR_RED, "the nebula fills the bar's box: {bar}");
    assert!(!bsgo::station::docked(Some(&frame), None));
    assert!(bsgo::station::docked(Some(&bottom("station-bar-hud-100-2560.png")), None), "the bar with no hull card");
}

#[test]
fn the_own_hull_bar_is_no_friendly_name() {
    // Live 2026-12-24 in Tartalon at 4K: the red hull bar was the one name found, so ship_change
    // clicked it for the outpost.
    let mut frame = RgbImage::new(3840, 2160);
    bsgo::pil::paste(&mut frame, &bsgo::fixtures::image("dashboard/assets/data/flight-tartalon-hull-3840-at-40-125.png"), 40, 125);
    assert_eq!(bsgo::station::friendly_names(&frame, 1.5124), []);
    // Nor is it anywhere else in the view: its red is deeper than a letter's.
    let mut elsewhere = RgbImage::new(3840, 2160);
    bsgo::pil::paste(&mut elsewhere, &bsgo::fixtures::image("dashboard/assets/data/flight-tartalon-hull-3840-at-40-125.png"), 1400, 700);
    assert_eq!(bsgo::station::friendly_names(&elsewhere, 1.5124), []);
}

#[test]
fn an_open_hangar_reads_open_when_the_bar_is_a_little_off_the_height_rule() {
    // Live 2026-12-24 at 4K: the bar measured 0.9% over the height rule, the rule was kept, and
    // the rails fell beside their boxes: the open hangar read shut (hangar_not_opened).
    let mut frame = RgbImage::new(3840, 2160);
    for (name, x, y) in [("hangar-4k-name-3840-at-610-350", 610, 350), ("hangar-4k-rails-3840-at-1280-330", 1280, 330),
                         ("hangar-4k-bar-3840-at-800-1920", 800, 1920)] {
        bsgo::pil::paste(&mut frame, &bsgo::fixtures::image(&format!("dashboard/assets/data/{name}.png")), x, y);
    }
    assert!(!hangar_open(Some(&frame), Some(2160.0 / 1665.0)), "the height rule misses the rails");
    assert!(hangar_open(Some(&frame), None));
}

#[test]
fn command_is_read_at_4k() {
    // Live 2026-12-24 at 4K: the button's crop fits 0.893 there and COMMAND read as not offered.
    let offered = |name: &str| {
        let mut frame = RgbImage::new(3840, 2160);
        bsgo::pil::paste(&mut frame, &bsgo::fixtures::image(&format!("dashboard/assets/data/{name}.png")), 1400, 1640);
        bsgo::station::command_offered(Some(&frame), Some(1.3087))
    };
    assert!(offered("hangar-4k-command-3840-at-1400-1640"));
    assert!(!offered("hangar-4k-no-command-3840-at-1400-1640"), "the ship flown now offers none");
}
