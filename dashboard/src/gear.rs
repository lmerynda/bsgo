//! Docked gear changes in the Item Shop: open it, the hold's weapons, install and uninstall by drag
//! (`gear.py`).
//!
//! Mapped live 2026-11-29 at the Gemino outpost (2560 x 1440, HUD factor 0.865) with a Level 1
//! 'Blitzer' Heavy Cannon Battery from the hold, round trip, nothing spent:
//! - Docked -> ITEM SHOP (bottom bar; not Ship Customization, which is paint, decals and the name).
//! - Tabs STORE (buying: REQUISITION), HOLD, LOCKER. A column of category icons on the left;
//!   Weapons is the gun. The ship's slot diagram on the right (P, W, C, H, E, R hexes).
//! - Install: drag the item's icon from the hold row onto a slot -> "INSTALL ITEM" with
//!   INSTALL / CANCEL. Uninstall: drag the slot's icon onto the hold list -> "UNINSTALL ITEM" with
//!   UNINSTALL / CANCEL. The confirm button sits at the same place in both.
//! - Right-click on a hold item opens its detail window (stats, upgrades), nothing else.
//!
//! Never clicked, and given no place here: SELL (on every hold row), SELL ALL JUNK ITEMS,
//! REQUISITION, UPGRADE (they spend or sell; the user, 2026-11-29: "be careful to not sell
//! equipment"). A confirm button is clicked only while its dialog is recognised.
//!
//! Places are HUD units (station.point): CENTRE from the screen centre, BOTTOM from its bottom centre.
//!
//! Not yet ported: the steps that click (open_hold_weapons, choose_type, clear_slots, fill_slots,
//! install, uninstall, GearChange): they run on program.run_program, which needs combat_log and
//! sector (a later wave).
//!
//! Deviation: Python's dict constants are ordered slices of pairs; an unknown ship or slot in
//! slot_point/slot_filled/slot_icon is None (Python: KeyError); `parse_ops` treats a slot or
//! type that is not a string as unknown (Python raised TypeError for a list or dict there).

use crate::exception::Exception;
use crate::pil::{self, Filter, Plane};
use crate::pyjson::round_int;
use crate::station::{self, Anchor};
use image::RgbImage;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub type Point = (i64, i64);

/// The Weapons category's submenu (it opens while the mouse rests on the icon), CENTRE.
pub const TYPES: &[(&str, Point)] = &[("Cannons", (-732, -102)), ("Missile launchers", (-732, -59)),
    ("Torpedo launchers", (-732, -16)), ("Flak", (-732, 27)), ("Point defense", (-732, 69)),
    ("Deployable", (-732, 112)), ("Mining", (-732, 154))];

/// Each ship's weapon slots on the diagram (CENTRE). Named by place on the diagram, not by the
/// flight HUD's slot keys: W1 the left view's nose, W2/W3 its upper pair, W4/W5 its lower pair,
/// W6 the right view's nose, W7/W8 its pair (the Jormung; each ship's diagram differs).
pub const SLOTS: &[(&str, &[(&str, Point)])] = &[
    ("Jormung", &[("W1", (188, -430)), ("W2", (73, -138)), ("W3", (313, -138)), ("W4", (66, 34)),
                  ("W5", (320, 34)), ("W6", (755, -425)), ("W7", (608, -125)), ("W8", (897, -125))]),
    // The Hel (8 weapon slots; live 2026-11-29 mining lasers in W1-W5 and W8): the left view's
    // nose, three pairs down it, and the right view's nose.
    ("Hel", &[("W1", (188, -457)), ("W2", (96, -312)), ("W3", (283, -312)), ("W4", (96, -194)),
              ("W5", (283, -194)), ("W6", (96, -74)), ("W7", (283, -74)), ("W8", (760, -422))]),
    // The Nidhogg (8 weapon slots, all fitted live 2026-11-29): the left view's two columns of
    // three (launchers W1-W3, guns W4-W6) and the right view's pair (guns W7, W8).
    ("Nidhogg", &[("W1", (64, -6)), ("W2", (6, 127)), ("W3", (69, 254)), ("W4", (335, -6)),
                  ("W5", (364, 127)), ("W6", (330, 254)), ("W7", (682, -162)), ("W8", (821, -162))]),
];

/// `SLOTS[ship]`.
pub fn slots(ship: &str) -> Option<&'static [(&'static str, Point)]> {
    SLOTS.iter().find(|(name, _)| *name == ship).map(|(_, slots)| *slots)
}

pub const ITEM_SHOP: Point = (0, -127); // BOTTOM: the station bar's Item Shop
pub const TABS: &[(&str, Point)] = &[("store", (-761, -530)), ("hold", (-525, -530)), ("locker", (-301, -530))]; // CENTRE
pub const WEAPONS: Point = (-990, -149); // CENTRE: the category column's Weapons icon
pub const FIRST_ROW: Point = (-880, -428); // CENTRE: the first hold row's item icon
pub const ROW_PITCH: i64 = 188; // HUD units between rows
pub const HOLD_DROP: Point = (-555, 35); // CENTRE: an empty part of the hold list (a slot dragged here uninstalls)
pub const OFF_MENU: Point = (-324, 324); // CENTRE: an empty part of the list, clear of the Weapons submenu
pub const REST: Point = (-1364, -659); // CENTRE: outside the shop panel, where no tooltip shows
pub const APPROACH: Point = (-98, -32); // HUD units from a button: where the mouse comes in from
pub const CONFIRM: Point = (-110, 287); // CENTRE: INSTALL / UNINSTALL in their dialogs
pub const CANCEL: Point = (110, 287); // CENTRE
/// The shop is told by words that never change: the STORE and LOCKER tab words and the SELL ALL
/// JUNK ITEMS button. Live 2026-11-29 the whole tab bar did not do: HOLD (181/200) went onto one
/// line, the shop passed for shut, and the ship change clicked its hangar thumbnails on it.
pub const SHOP_WORDS: &[(&str, BoxHud)] = &[("store", (-824, -545, -697, -515)), ("locker", (-372, -545, -229, -515)),
                                            ("junk", (-902, 457, -555, 526))];
pub const TITLE_BOX: BoxHud = (-208, -381, 208, -341); // CENTRE: a dialog's title line
pub const TYPE_LINE: BoxHud = (-110, -9, 110, 9); // around a submenu line: its word (live 0.08-0.25 shown, 0.0 not)
pub const SLOT_LABEL: BoxHud = (-69, 52, 69, 81); // from a slot: the UPGRADE label a filled slot has under it
pub const ROW_NAME: BoxHud = (46, -40, 671, -23); // from a row's icon: its name line
pub const ICON: i64 = 28; // HUD units: half an item icon (slot hex or hold row)
pub const ICON_SEARCH: i64 = 46; // HUD units: half the area an icon is looked for in
pub const ICON_MATCH: f64 = 0.8; // live: the same item 0.88-0.97 slot against row, another 0.36 at most
pub const BRIGHT: f64 = 0.03; // live: a label or name 0.095-0.21 of its box over 170, an empty one 0.0
pub const MATCH: f64 = 0.9;

/// What each ship carries where, by weapon type, in fill order: the setup a gear move restores.
pub const LOADOUTS: &[(&str, &[(&str, &[&str])])] = &[
    ("Hel", &[("Mining", &["W1", "W2", "W3", "W4", "W5", "W8", "W6", "W7"])]),
    ("Nidhogg", &[("Missile launchers", &["W1", "W2", "W3"]), ("Cannons", &["W4", "W5", "W6", "W7", "W8"])]),
    // The user, 2026-11-29: three launchers all on the left side (flight HUD slots 1-3).
    ("Jormung", &[("Missile launchers", &["W7", "W4", "W2"]), ("Cannons", &["W1", "W3", "W5", "W6", "W8"])]),
];

/// Diagram slot -> flight HUD slot. The Jormung's, live 2026-11-29: launchers fitted in W1-W3 came up
/// in HUD 3, 4, 6 and guns in W4-W8 in 1, 2, 5, 7, 8; which of each pair is left (W2 3 / W3 6, W4 2 /
/// W5 7) follows the left view, and W7 1 / W8 8 is inferred from it, not yet seen on its own.
pub const HUD_SLOTS: &[(&str, &[(&str, i64)])] = &[
    ("Jormung", &[("W1", 4), ("W2", 3), ("W3", 6), ("W4", 2), ("W5", 7), ("W6", 5), ("W7", 1), ("W8", 8)]),
];

pub type BoxHud = (i64, i64, i64, i64);

/// tabs.png, install.png, uninstall.png at HUD factor 1.
pub fn crops() -> PathBuf {
    crate::fixtures::repo_root().join("tools").join("offline-bot").join("bsgo_offline").join("data").join("gear")
}

/// A box as grey at HUD factor 1, so a crop learnt at one size matches at another.
fn grey(image: &RgbImage, area: BoxHud, scale: Option<f64>) -> Plane {
    station::grey_resized(image, area, Anchor::Centre, scale, (area.2 - area.0) as usize, (area.3 - area.1) as usize)
}

fn score(image: Option<&RgbImage>, area: BoxHud, name: &str, scale: Option<f64>, crops: &Path) -> Option<f64> {
    let image = image?;
    let known = station::learnt(&crops.join(format!("{name}.png")))?;
    let seen = grey(image, area, scale);
    if (known.width, known.height) != (seen.width, seen.height) {
        return None;
    }
    Some(station::correlation(&known, &seen).unwrap_or(0.0))
}

/// Keep `name`'s crop (a SHOP_WORDS name, install, uninstall) from a frame that shows it.
pub fn learn(image: &RgbImage, name: &str, scale: Option<f64>, crops: &Path) -> std::io::Result<()> {
    let area = SHOP_WORDS.iter().find(|(word, _)| *word == name).map_or(TITLE_BOX, |(_, area)| *area);
    std::fs::create_dir_all(crops)?;
    grey(image, area, scale).to_gray().save(crops.join(format!("{name}.png"))).map_err(std::io::Error::other)
}

/// Whether the Item Shop shows: two of its three fixed words (a tooltip may cover one).
pub fn shop_open(image: Option<&RgbImage>, scale: Option<f64>, crops: &Path) -> bool {
    SHOP_WORDS.iter().filter(|(name, area)| score(image, *area, name, scale, crops).is_some_and(|s| s >= MATCH)).count() >= 2
}

/// "install", "uninstall" or None: which confirm dialog shows.
pub fn dialog(image: Option<&RgbImage>, scale: Option<f64>, crops: &Path) -> Option<&'static str> {
    let scores = ["install", "uninstall"].map(|name| (name, score(image, TITLE_BOX, name, scale, crops)));
    // Python's max(): the first of equal keys.
    let mut best = scores[0];
    if scores[1].1.unwrap_or(-2.0) > best.1.unwrap_or(-2.0) {
        best = scores[1];
    }
    best.1.filter(|s| *s >= MATCH).map(|_| best.0)
}

pub fn row_point(image: &RgbImage, row: i64, scale: Option<f64>) -> Point {
    station::point(image, (FIRST_ROW.0, FIRST_ROW.1 + row * ROW_PITCH), Anchor::Centre, scale)
}

/// None for a ship or slot with no diagram measured (Python: KeyError).
pub fn slot_point(image: &RgbImage, ship: &str, slot: &str, scale: Option<f64>) -> Option<Point> {
    let place = slots(ship)?.iter().find(|(name, _)| *name == slot)?.1;
    Some(station::point(image, place, Anchor::Centre, scale))
}

/// The share of `area` (HUD units from the pixel `centre`) whose darkest channel is over 170.
pub fn bright(image: &RgbImage, centre: Point, area: BoxHud) -> f64 {
    let s = station::scale_of(image, None);
    let at = |base: i64, offset: i64| round_int(base as f64 + offset as f64 * s);
    let rgb = pil::crop(image, at(centre.0, area.0), at(centre.1, area.1), at(centre.0, area.2), at(centre.1, area.3));
    let total = rgb.width() as usize * rgb.height() as usize;
    if total == 0 {
        return 0.0;
    }
    rgb.pixels().filter(|p| p[0].min(p[1]).min(p[2]) > 170).count() as f64 / total as f64
}

/// Whether `slot` holds an item (its UPGRADE label shows under it).
pub fn slot_filled(image: &RgbImage, ship_name: &str, slot: &str) -> Option<bool> {
    Some(bright(image, slot_point(image, ship_name, slot, None)?, SLOT_LABEL) >= BRIGHT)
}

/// Whether the hold list has an item on `row` (its name line).
pub fn row_present(image: &RgbImage, row: i64) -> bool {
    bright(image, row_point(image, row, None), ROW_NAME) >= BRIGHT
}

fn patch(image: &RgbImage, centre: Point, half: i64) -> RgbImage {
    let r = round_int(half as f64 * station::scale_of(image, None));
    pil::crop(image, centre.0 - r, centre.1 - r, centre.0 + r, centre.1 + r)
}

/// The item icon in `slot`, as an image at HUD factor 1 (to be found again in the hold).
pub fn slot_icon(image: &RgbImage, ship_name: &str, slot: &str) -> Option<RgbImage> {
    let size = (2 * ICON) as usize;
    Some(pil::resize_rgb(&patch(image, slot_point(image, ship_name, slot, None)?, ICON), size, size, Filter::Bicubic))
}

/// How well hold row `row`'s icon matches `icon` (slot_icon): the best aligned colour match.
pub fn icon_score(image: &RgbImage, row: i64, icon: &RgbImage) -> f64 {
    let s = station::scale_of(image, None);
    let side = round_int(2.0 * ICON as f64 * s).max(1) as usize;
    let template = pil::resize_rgb(icon, side, side, Filter::Bicubic);
    let area = patch(image, row_point(image, row, None), ICON_SEARCH);
    let (width, height) = (area.width() as usize, area.height() as usize);
    if width < side || height < side {
        return -1.0;
    }
    let floats = |image: &RgbImage| image.as_raw().iter().map(|&v| v as f32).collect::<Vec<f32>>();
    crate::cv::match_template_ccoeff_normed(&floats(&area), width, height, &floats(&template), side, side, 3)
        .into_iter().fold(f64::NEG_INFINITY, f64::max)
}

/// (row, icon file) of the best match between the hold's rows and the carried icons, or None.
pub fn carried_row(image: &RgbImage, carried: &Path) -> Option<(i64, PathBuf)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(carried).ok()?.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "png")).collect();
    paths.sort();
    let mut best: Option<(f64, i64, PathBuf)> = None;
    for path in paths {
        let Ok(opened) = image::open(&path) else { continue };
        let icon = opened.to_rgb8();
        for row in 0..5 {
            if !row_present(image, row) {
                break;
            }
            let score = icon_score(image, row, &icon);
            if score >= ICON_MATCH && best.as_ref().is_none_or(|b| score > b.0) {
                best = Some((score, row, path.clone()));
            }
        }
    }
    best.map(|(_, row, path)| (row, path))
}

fn has_slot(ship: &str, slot: Option<&Value>) -> bool {
    let slot = slot.and_then(Value::as_str);
    slots(ship).is_some_and(|known| known.iter().any(|(name, _)| Some(*name) == slot))
}

/// Python `value in (None, True)`: `1` and `1.0` equal True.
fn none_or_true(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(true)) => true,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// `ops` as given, or ValueError: [{"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}].
pub fn parse_ops(ship_name: &Value, ops: &Value) -> Result<Value, Exception> {
    let Some(ship) = ship_name.as_str().filter(|ship| slots(ship).is_some()) else {
        return Err(Exception::value("ship: no slot diagram measured"));
    };
    let Some(list) = ops.as_array().filter(|ops| !ops.is_empty() && ops.len() <= 16) else {
        return Err(Exception::value("ops"));
    };
    for (index, op) in list.iter().enumerate() {
        let kinds: Vec<&str> = ["install", "uninstall", "clear", "fill", "forget"].into_iter()
            .filter(|kind| op.as_object().is_some_and(|o| o.contains_key(*kind))).collect();
        if kinds.len() != 1 || !op[kinds[0]].is_object() {
            return Err(Exception::value(format!("op {index}: install, uninstall, clear, fill or forget")));
        }
        let (kind, detail) = (kinds[0], &op[kinds[0]]);
        if kind == "forget" {
            continue;
        }
        if kind == "clear" || kind == "fill" {
            let chosen = detail.get("slots").and_then(Value::as_array);
            if !chosen.is_some_and(|s| !s.is_empty() && s.iter().all(|slot| has_slot(ship, Some(slot)))) {
                return Err(Exception::value(format!("op {index}: slots")));
            }
            let kind_known = detail.get("type").and_then(Value::as_str).is_some_and(|t| TYPES.iter().any(|(n, _)| *n == t));
            if kind == "fill" && !kind_known {
                return Err(Exception::value(format!("op {index}: type")));
            }
            let carry = detail.get("carry");
            let carry_ok = matches!(carry, None | Some(Value::Null)) || carry.and_then(Value::as_str).is_some_and(|c| c == "new" || c == "add");
            if !carry_ok || !none_or_true(detail.get("carried")) {
                return Err(Exception::value(format!("op {index}: carry new|add, carried true")));
            }
            continue;
        }
        if !has_slot(ship, detail.get("slot")) {
            return Err(Exception::value(format!("op {index}: slot")));
        }
        let row = detail.get("row").filter(|r| r.is_i64() || r.is_u64()).and_then(Value::as_i64);
        if kind == "install" && !row.is_some_and(|r| (0..5).contains(&r)) {
            return Err(Exception::value(format!("op {index}: row 0-4")));
        }
    }
    Ok(ops.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// test_gear.test_ops_are_checked_before_anything_is_clicked
    #[test]
    fn ops_are_checked_before_anything_is_clicked() {
        let ok = json!([{"fill": {"type": "Mining", "slots": ["W1", "W2"]}}, {"clear": {"slots": ["W3"]}},
                        {"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}]);
        assert_eq!(parse_ops(&json!("Jormung"), &ok).unwrap(), ok);
        let five: Vec<Value> = (0..5).flat_map(|_| ok.as_array().unwrap().clone()).collect();
        for (ship, ops) in [("Surtur", ok.clone()), ("Jormung", json!([])), ("Jormung", json!([{"sell": {"row": 0}}])),
                            ("Jormung", json!([{"fill": {"type": "Lasers", "slots": ["W1"]}}])),
                            ("Jormung", json!([{"clear": {"slots": ["W9"]}}])), ("Jormung", json!([{"install": {"row": 5, "slot": "W1"}}])),
                            ("Jormung", json!([{"install": {"row": -1, "slot": "W1"}}])), ("Jormung", Value::Array(five))] {
            let error = parse_ops(&json!(ship), &ops).unwrap_err();
            assert_eq!(error.kind, "ValueError", "{ship} {ops}");
        }
        assert!(parse_ops(&json!("Hel"), &json!([{"forget": {}}, {"clear": {"slots": ["W8"], "carry": "add", "carried": true}}])).is_ok());
        assert!(parse_ops(&json!("Hel"), &json!([{"clear": {"slots": ["W8"], "carry": "keep"}}])).is_err());
    }
}
