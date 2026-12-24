//! station's and gear's image readers against Python on every station and gear fixture frame, at
//! its own size and shrunk to 1920 x 1080 (goldens/station_gear.json, dashboard/parity/station_gear.py).
//! Learnt-crop scores, bright shares and red shares compare exactly; cv2.matchTemplate's icon
//! scores within 1e-4 (as tests/pil_cv_parity.rs), and on the same side of ICON_MATCH.
//! Recorded from Rust since 2026-12-24: the 1920 x 1080 rows with the docked bar in view, placed by the bar's own measured scale.

use bsgo::fixtures::{self, golden};
use bsgo::gear::{self, ICON_MATCH};
use bsgo::pil::{self, Filter};
use bsgo::station::{self, Anchor};
use image::RgbImage;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn optional(score: Option<f64>) -> Value {
    score.map_or(Value::Null, |s| json!(s))
}

fn read(image: &RgbImage) -> Map<String, Value> {
    let crops = gear::crops();
    let names = station::names();
    let mut row = Map::new();
    row.insert("docked".into(), json!(station::docked(Some(image), None)));
    row.insert("dock_offered".into(), json!(station::dock_offered(Some(image), None)));
    row.insert("command_offered".into(), json!(station::command_offered(Some(image), None)));
    row.insert("hangar_open".into(), json!(station::hangar_open(Some(image), None)));
    row.insert("names".into(), Value::Object(["Hel", "Jormung", "Nidhogg", "Surtur"].iter()
        .map(|ship| (ship.to_string(), optional(station::name_score(image, ship, None, &names)))).collect()));
    row.insert("name_bright".into(), json!(station::share_over(&station::name_crop(image, None), 180)));
    row.insert("shop_open".into(), json!(gear::shop_open(Some(image), None, &crops)));
    row.insert("dialog".into(), json!(gear::dialog(Some(image), None, &crops)));
    let score = |name: &str, area| {
        let known = station::learnt(&crops.join(format!("{name}.png"))).unwrap();
        let seen = station::grey_resized(image, area, Anchor::Centre, None, known.width, known.height);
        optional(Some(station::correlation(&known, &seen).unwrap_or(0.0)))
    };
    row.insert("words".into(), Value::Object(gear::SHOP_WORDS.iter().map(|(name, area)| (name.to_string(), score(name, *area))).collect()));
    row.insert("titles".into(), Value::Object(["install", "uninstall"].iter().map(|name| (name.to_string(), score(name, gear::TITLE_BOX))).collect()));
    row.insert("slots".into(), Value::Object(gear::SLOTS.iter().map(|(ship, slots)| (ship.to_string(), Value::Object(slots.iter()
        .map(|(slot, _)| (slot.to_string(), json!(gear::bright(image, gear::slot_point(image, ship, slot, None).unwrap(), gear::SLOT_LABEL))))
        .collect()))).collect()));
    row.insert("rows".into(), json!((0..5).map(|r| gear::bright(image, gear::row_point(image, r, None), gear::ROW_NAME)).collect::<Vec<_>>()));
    row.insert("icons".into(), Value::Object(gear::SLOTS.iter().map(|(ship, _)| {
        let icon = gear::slot_icon(image, ship, "W4").unwrap();
        (ship.to_string(), json!(format!("{:x}", Sha256::digest(icon.as_raw()))))
    }).collect()));
    row.insert("rails".into(), json!(station::RAILS.iter().map(|rail| station::red_share(&station::crop(image, *rail, Anchor::Centre, None))).collect::<Vec<_>>()));
    row.insert("bar".into(), json!(station::red_share(&station::crop(image, station::BAR, Anchor::Bottom, None))));
    row.insert("friendly".into(), Value::Object([0.865, 1.0].iter().map(|scale| (crate_float(*scale),
        json!(station::friendly_names(image, *scale).iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()))).collect()));
    let mut points: Vec<(i64, i64)> = [(station::UNDOCK, Anchor::Top), (station::DOCK, Anchor::Top), (station::HANGAR, Anchor::Bottom),
        (station::COMMAND, Anchor::Centre), (station::OK, Anchor::Centre), (gear::CONFIRM, Anchor::Centre), (gear::ITEM_SHOP, Anchor::Bottom)]
        .iter().map(|(place, anchor)| station::point(image, *place, *anchor, None)).collect();
    points.extend(station::slots().iter().map(|slot| station::point(image, *slot, Anchor::Centre, None)));
    points.extend((0..5).map(|r| gear::row_point(image, r, None)));
    row.insert("points".into(), json!(points.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()));
    row
}

/// Python's str() of a float key.
fn crate_float(scale: f64) -> String {
    bsgo::pyjson::float_repr(scale)
}

fn frame(name: &str) -> RgbImage {
    fixtures::image(&format!("tools/offline-bot/tests/fixtures/{name}.png"))
}

#[test]
fn every_reader_matches_python_on_every_frame_and_size() {
    fixtures::ensure();
    let golden = golden("station_gear.json");
    assert_eq!(json!(station::slots().iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()), golden["slots"]);
    let mut differ = Vec::new();
    for expected in golden["frames"].as_array().unwrap() {
        let name = expected["frame"].as_str().unwrap();
        let mut image = frame(name);
        let size = (expected["size"][0].as_u64().unwrap() as u32, expected["size"][1].as_u64().unwrap() as u32);
        if image.dimensions() != size {
            image = pil::resize_rgb(&image, size.0 as usize, size.1 as usize, Filter::Bicubic);
        }
        let got = read(&image);
        for (key, value) in &got {
            if value != &expected[key.as_str()] {
                differ.push(format!("{name} {size:?} {key}: python {} rust {value}", expected[key.as_str()]));
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("
"));
    assert_eq!(json!(station::dock_offered(Some(&RgbImage::new(2560, 1440)), None)), golden["blank_dock_offered"]);
}

#[test]
fn carried_icons_match_python_within_matchtemplates_rounding() {
    fixtures::ensure();
    let golden = golden("station_gear.json");
    let fitted = frame("gear/nidhogg-fitted");
    for case in golden["matches"].as_array().unwrap() {
        let hold = frame(&format!("gear/{}", case["list"].as_str().unwrap()));
        let slot = case["slot"].as_str().unwrap();
        let icon = gear::slot_icon(&fitted, "Nidhogg", slot).unwrap();
        for (row, expected) in case["scores"].as_array().unwrap().iter().enumerate() {
            let (got, expected) = (gear::icon_score(&hold, row as i64, &icon), expected.as_f64().unwrap());
            assert!((got - expected).abs() < 1e-4, "{case} row {row}: {got} vs {expected}");
            assert_eq!(got >= ICON_MATCH, expected >= ICON_MATCH, "{case} row {row}");
        }
    }
}

/// test_gear.py, on the same frames.
#[test]
fn the_item_shop_its_dialogs_slots_and_rows_read_as_test_gear_expects() {
    fixtures::ensure();
    let crops = gear::crops();
    let shop = |name: &str| gear::shop_open(Some(&frame(&format!("gear/{name}"))), None, &crops);
    let dialog = |name: &str| gear::dialog(Some(&frame(&format!("gear/{name}"))), None, &crops);
    for name in ["hold-weapons", "install-dialog", "uninstall-dialog", "shop-taken-for-hangar", "shop-hold-one-line", "shop-under-tooltip"] {
        assert!(shop(name), "{name}");
    }
    for name in ["station-lobby", "ship-customization", "event-shop", "station-hangar", "station-hangar-other-ship", "upgrade-window"] {
        assert!(!shop(name), "{name}");
    }
    assert!(!gear::shop_open(Some(&RgbImage::new(2560, 1440)), None, &crops), "black frame");
    assert_eq!(dialog("install-dialog"), Some("install"));
    assert_eq!(dialog("uninstall-dialog"), Some("uninstall"));
    for name in ["hold-weapons", "station-lobby", "ship-customization", "event-shop", "upgrade-window"] {
        assert_eq!(dialog(name), None, "{name}");
    }
    assert_eq!(gear::dialog(None, None, &crops), None);

    // The confirm click lands on the dialog's left button, brighter than the gap between the two.
    for name in ["install-dialog", "uninstall-dialog"] {
        let image = frame(&format!("gear/{name}"));
        let (x, y) = station::point(&image, gear::CONFIRM, Anchor::Centre, None);
        assert_eq!((x, y), (1185, 968));
        let gap = station::point(&image, (0, gear::CONFIRM.1), Anchor::Centre, None);
        assert_ne!(image.get_pixel(x as u32, y as u32), image.get_pixel(gap.0 as u32, gap.1 as u32), "{name}");
    }

    // Places follow the HUD factor, not the screen size.
    let live = RgbImage::new(2560, 1440);
    assert_eq!(gear::row_point(&live, 0, None), (519, 350));
    assert_eq!(gear::slot_point(&live, "Jormung", "W2", None), Some((1343, 601)));
    let (x, y) = gear::slot_point(&RgbImage::new(1920, 1080), "Jormung", "W2", None).unwrap();
    assert!((x as f64 - (960.0 + 63.0 * 0.75)).abs() <= 1.0 && (y as f64 - (540.0 - 119.0 * 0.75)).abs() <= 1.0, "{x} {y}");
    assert_eq!(gear::slot_point(&live, "Surtur", "W1", None), None, "no diagram measured for it");
    let types: Vec<(i64, i64)> = gear::TYPES.iter().map(|(_, place)| station::point(&live, *place, Anchor::Centre, None)).collect();
    assert_eq!((types[0], types[6]), ((647, 632), (647, 853)));
    assert!(types.windows(2).all(|pair| pair[0].1 < pair[1].1));

    let filled = |name: &str, ship: &str| gear::slots(ship).unwrap().iter()
        .filter(|(slot, _)| gear::slot_filled(&frame(&format!("gear/{name}")), ship, slot).unwrap()).map(|(slot, _)| *slot).collect::<Vec<_>>();
    assert_eq!(filled("hold-weapons", "Jormung"), ["W3", "W7", "W8"]);
    assert_eq!(filled("blitzer-in-W2", "Jormung"), ["W2", "W3", "W7", "W8"]);
    assert!(filled("station-lobby", "Jormung").is_empty(), "no shop: nothing reads as filled");
    assert_eq!(filled("nidhogg-fitted", "Nidhogg"), ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"]);
    let rows = |name: &str| (0..4).map(|row| gear::row_present(&frame(&format!("gear/{name}")), row)).collect::<Vec<_>>();
    assert_eq!(rows("hold-weapons"), [true, true, false, false], "the Blitzer and a point defence");
    assert_eq!(rows("mining-list-empty"), [false; 4], "no mining lasers in the hold");

    // The shop and the hangar are told apart, whatever the hold count or a tooltip.
    for name in ["shop-taken-for-hangar", "shop-hold-one-line", "shop-under-tooltip", "upgrade-window"] {
        assert!(!station::hangar_open(Some(&frame(&format!("gear/{name}"))), None), "{name}");
    }
    for name in ["station-hangar", "station-hangar-other-ship"] {
        assert!(station::hangar_open(Some(&frame(&format!("gear/{name}"))), None), "{name}");
    }
}

/// test_gear.test_a_fill_of_carried_items_takes_the_best_matching_row
#[test]
fn a_fill_of_carried_items_takes_the_best_matching_row() {
    fixtures::ensure();
    let (fitted, cannons) = (frame("gear/nidhogg-fitted"), frame("gear/cannons-blitzer-crippler"));
    let folder = std::env::temp_dir().join(format!("bsgo-carried-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&folder).unwrap();
    gear::slot_icon(&fitted, "Nidhogg", "W4").unwrap().save(folder.join("00-Nidhogg-W4.png")).unwrap();
    let (row, used) = gear::carried_row(&cannons, &folder).unwrap();
    assert_eq!((row, used.file_name().unwrap().to_str().unwrap()), (1, "00-Nidhogg-W4.png"));
    std::fs::remove_file(&used).unwrap();
    assert_eq!(gear::carried_row(&cannons, &folder), None, "nothing carried: nothing taken");
    let _ = std::fs::remove_dir_all(&folder);
}

/// test_ship_change's station checks on the frames that exist (docked-after-loss and
/// docked-after-revenant were never packed into tools/test-fixtures).
#[test]
fn docked_and_dock_offered_read_as_test_ship_change_expects() {
    fixtures::ensure();
    let load = |name: &str| frame(&format!("station/{name}"));
    assert!(station::docked(Some(&load("docked")), None));
    for flying in ["arrival", "flight-start", "outpost-selected"] {
        assert!(!station::docked(Some(&load(flying)), None), "{flying}");
    }
    assert!(station::dock_offered(Some(&load("outpost-selected")), None));
    for flying in ["flight-start", "arrival", "flight-hatir-nebula"] {
        assert!(!station::dock_offered(Some(&load(flying)), None), "{flying}");
    }
    assert!(!station::docked(None, None) && !station::dock_offered(None, None) && !station::hangar_open(None, None));
    assert!(!station::command_offered(None, None));
}
