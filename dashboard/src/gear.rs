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
//! Deviation: Python's dict constants are ordered slices of pairs; an unknown ship or slot in
//! slot_point/slot_filled/slot_icon is None (Python: KeyError); `parse_ops` treats a slot or
//! type that is not a string as unknown (Python raised TypeError for a list or dict there).
//! The module-level `KEEP` hook is a `keep` argument the steps pass down; a GearError is an
//! `Exception` of kind "GearError". run_gear_change takes an optional sleep (Python: time.sleep).

use crate::exception::Exception;
use crate::pil::{self, Filter, Plane};
use crate::program::{Core, Program, RunOptions, run_program};
use crate::pyjson::round_int;
use crate::ship::Ship;
use crate::ship_change::{Sleep, keep_frame, real_sleep};
use crate::station::{self, Anchor};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
/// A ship and its (weapon type, slots in fill order) pairs.
pub type Loadout = (&'static str, &'static [(&'static str, &'static [&'static str])]);

pub const LOADOUTS: &[Loadout] = &[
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

/// A gear step that did not show what it should; nothing further is clicked.
pub fn gear_error(message: impl Into<String>) -> Exception {
    Exception::new("GearError", message)
}

/// Saves a frame for the run's evidence (`GearChange.keep`).
pub type Keep<'a> = &'a mut dyn FnMut(&str) -> Result<(), Exception>;

fn filled(image: &RgbImage, ship_name: &str, slot: &str) -> Result<bool, Exception> {
    slot_filled(image, ship_name, slot).ok_or_else(|| Exception::new("KeyError", format!("'{slot}'")))
}

fn centre(image: &RgbImage, place: Point) -> Point {
    station::point(image, place, Anchor::Centre, None)
}

/// Docked: the Item Shop and its HOLD tab (a weapon type is chosen by choose_type).
pub fn open_hold_weapons(ship: &Ship, settle: f64, sleep: &Sleep) -> Result<RgbImage, Exception> {
    let image = ship.capture(30.0)?;
    // A tooltip left by the mouse hides the bar and the tabs: off the panel first.
    let (x, y) = centre(&image, REST);
    ship.hover(x, y, "gear_rest")?;
    sleep(0.8);
    let mut image = ship.capture(30.0)?;
    let crops = crops();
    if dialog(Some(&image), None, &crops).is_some() {
        // One left open by a stopped run: cancelled, nothing confirmed.
        let (x, y) = centre(&image, CANCEL);
        ship.click(x, y, "gear_cancel_left_dialog", "left")?;
        sleep(settle);
        image = ship.capture(30.0)?;
        if dialog(Some(&image), None, &crops).is_some() {
            return Err(gear_error("left_dialog_not_closed"));
        }
    }
    if !station::docked(Some(&image), None) {
        return Err(gear_error("not_docked"));
    }
    if !shop_open(Some(&image), None, &crops) {
        let (x, y) = station::point(&image, ITEM_SHOP, Anchor::Bottom, None);
        ship.click(x, y, "gear_item_shop", "left")?;
        sleep(settle);
        image = ship.capture(30.0)?;
        if !shop_open(Some(&image), None, &crops) {
            return Err(gear_error("item_shop_not_open"));
        }
    }
    let hold = TABS.iter().find(|(name, _)| *name == "hold").map(|(_, place)| *place).unwrap_or_default();
    let (x, y) = centre(&image, hold);
    ship.click(x, y, "gear_hold_tab", "left")?;
    sleep(settle);
    ship.capture(30.0)
}

/// Show only the hold's weapons of `kind` (TYPES): rest on Weapons until the submenu shows its
/// line, then click it. Live 2026-11-29 a click 1 s after the hover found no menu yet, the list
/// stayed on every weapon, and a fill of Cannons also installed a point-defence battery.
pub fn choose_type(ship: &Ship, kind: &str, settle: f64, sleep: &Sleep) -> Result<RgbImage, Exception> {
    let image = ship.capture(30.0)?;
    if !shop_open(Some(&image), None, &crops()) {
        return Err(gear_error("item_shop_not_open"));
    }
    let place = TYPES.iter().find(|(name, _)| *name == kind).map(|(_, place)| *place)
        .ok_or_else(|| Exception::new("KeyError", format!("'{kind}'")))?;
    let line = centre(&image, place);
    // A menu left open from before ignores clicks (live: the first filter of a run did nothing while
    // the second worked): off it first, until it has folded, so the click is on a fresh one.
    let off = centre(&image, OFF_MENU);
    ship.hover(off.0, off.1, "gear_off_menu")?;
    let mut folded = false;
    for _ in 0..10 {
        sleep(0.5);
        if bright(&ship.capture(30.0)?, line, TYPE_LINE) < BRIGHT {
            folded = true;
            break;
        }
    }
    if !folded {
        return Err(gear_error("type_menu_stays_open"));
    }
    let weapons = centre(&image, WEAPONS);
    ship.hover(weapons.0, weapons.1, "gear_weapons_menu")?;
    let mut shown = false;
    for _ in 0..10 {
        sleep(0.5);
        if bright(&ship.capture(30.0)?, line, TYPE_LINE) >= BRIGHT {
            shown = true;
            break;
        }
    }
    if !shown {
        return Err(gear_error("type_menu_not_shown"));
    }
    sleep(1.0); // the menu fades in: a click as its line first shows went unheard (live)
    ship.click(line.0, line.1, "gear_type", "left")?;
    // Rest before moving: live, a move 0.16 s after the click (onto the menu) left the filter unset.
    sleep(settle);
    ship.hover(off.0, off.1, "gear_off_menu")?;
    sleep(settle);
    let image = ship.capture(30.0)?;
    if bright(&image, line, TYPE_LINE) >= BRIGHT {
        return Err(gear_error("type_not_taken")); // the menu still open: the list may hold every weapon
    }
    Ok(image)
}

fn carried_count(carried: &Path) -> usize {
    std::fs::read_dir(carried).map(|entries| entries.filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "png")).count()).unwrap_or(0)
}

/// Uninstall each of `slots` that holds an item; the slots emptied. With `carried` (a folder),
/// each removed item's icon is kept there, for a later fill to put exactly those items back.
pub fn clear_slots(ship: &Ship, ship_name: &str, slots: &[String], settle: f64, sleep: &Sleep, carried: Option<&Path>,
                   keep: Keep) -> Result<Vec<String>, Exception> {
    let mut emptied = Vec::new();
    for slot in slots {
        let image = ship.capture(30.0)?;
        if filled(&image, ship_name, slot)? {
            let icon = slot_icon(&image, ship_name, slot).ok_or_else(|| Exception::new("KeyError", format!("'{slot}'")))?;
            uninstall(ship, ship_name, slot, settle, sleep, keep)?;
            if let Some(carried) = carried {
                // Kept only once it is out (live: an unheard UNINSTALL left the icon of an item still
                // fitted, which a fill could then have taken a spare of its kind for).
                std::fs::create_dir_all(carried).map_err(|e| Exception::new("OSError", e.to_string()))?;
                let taken = carried_count(carried);
                icon.save(carried.join(format!("{taken:02}-{ship_name}-{slot}.png"))).map_err(|e| Exception::new("OSError", e.to_string()))?;
            }
            if filled(&ship.capture(30.0)?, ship_name, slot)? {
                return Err(gear_error(format!("{slot}_still_filled")));
            }
            emptied.push(slot.clone());
        }
    }
    Ok(emptied)
}

/// Install the hold's `kind` weapons, first row each time (the filter applied anew), into each
/// empty slot of `slots` until the list runs out; the slots filled.
#[allow(clippy::too_many_arguments)] // Python's signature: the steps pass them all down
pub fn fill_slots(ship: &Ship, ship_name: &str, kind: &str, slots: &[String], settle: f64, sleep: &Sleep, keep: Keep,
                  carried: Option<&Path>) -> Result<Vec<String>, Exception> {
    let mut done = Vec::new();
    for slot in slots {
        if filled(&ship.capture(30.0)?, ship_name, slot)? {
            continue;
        }
        // Again for every slot: live 2026-11-29 the list fell back to every weapon after an install,
        // and the next row 0 was a point-defence battery, not a cannon.
        let image = choose_type(ship, kind, 1.2, sleep)?;
        keep(&format!("{kind}-for-{slot}"))?;
        let (row, used) = match carried {
            // Only items a clear took out (live 2026-11-29: the hold's spare Level 1 Blitzer was row 0
            // of Cannons, above the Nidhogg's own Level 10 Crippler, and went in instead).
            Some(carried) => match carried_row(&image, carried) {
                Some((row, used)) => (row, Some(used)),
                None => break,
            },
            None => {
                if !row_present(&image, 0) {
                    break;
                }
                (0, None)
            }
        };
        install(ship, row, ship_name, slot, settle, sleep, keep)?;
        if let Some(used) = used {
            std::fs::remove_file(&used).map_err(|e| Exception::new("FileNotFoundError", e.to_string()))?;
        }
        keep(&format!("installed-{slot}"))?;
        if !filled(&ship.capture(30.0)?, ship_name, slot)? {
            return Err(gear_error(format!("{slot}_not_filled")));
        }
        done.push(slot.clone());
    }
    Ok(done)
}

/// Click INSTALL / UNINSTALL in the shown dialog, in the ui_probe's rhythm: each move, then
/// 1.2 s and a capture, then a plain click. Live 2026-11-29 that rhythm took 8 confirms out of 8,
/// while faster ones (polling the dialog every 0.3 s, 0.2-0.6 s on the button) and a slow
/// press-hold-release were ignored again and again within a run. Clicked again (3 at most) only
/// while the dialog still shows.
fn confirm(ship: &Ship, expected: &str, sleep: &Sleep, keep: Keep) -> Result<(), Exception> {
    let crops = crops();
    let pace = || -> Result<RgbImage, Exception> {
        sleep(1.2);
        ship.capture(30.0)
    };
    let mut image = pace()?;
    for _ in 0..8 {
        if dialog(Some(&image), None, &crops) == Some(expected) {
            break;
        }
        image = pace()?;
    }
    let shown = dialog(Some(&image), None, &crops);
    if shown != Some(expected) {
        if shown.is_some() {
            let (x, y) = centre(&image, CANCEL);
            ship.click(x, y, "gear_cancel", "left")?;
        }
        return Err(gear_error(format!("{expected}_dialog_not_shown")));
    }
    let button = centre(&image, CONFIRM);
    let s = station::scale_of(&image, None);
    let rest = centre(&image, REST);
    for attempt in 0..3 {
        keep(&format!("{expected}-dialog-{attempt}"))?;
        ship.hover(round_int(button.0 as f64 + APPROACH.0 as f64 * s), round_int(button.1 as f64 + APPROACH.1 as f64 * s),
                   "gear_near_confirm")?;
        pace()?;
        ship.hover(button.0, button.1, "gear_on_confirm")?;
        pace()?;
        ship.click(button.0, button.1, &format!("gear_{expected}"), "left")?;
        pace()?;
        // Off the panel: live 2026-11-29 the mouse left on a hold row showed its tooltip over the ship
        // diagram, and an emptied slot read as still filled.
        ship.hover(rest.0, rest.1, "gear_rest")?;
        if dialog(Some(&pace()?), None, &crops).is_none() {
            return Ok(());
        }
    }
    Err(gear_error(format!("{expected}_dialog_still_open")))
}

/// Drag hold row `row`'s item onto `slot` and confirm INSTALL.
pub fn install(ship: &Ship, row: i64, ship_name: &str, slot: &str, settle: f64, sleep: &Sleep, keep: Keep) -> Result<(), Exception> {
    let image = ship.capture(30.0)?;
    if !shop_open(Some(&image), None, &crops()) {
        return Err(gear_error("item_shop_not_open"));
    }
    let from = row_point(&image, row, None);
    let to = slot_point(&image, ship_name, slot, None).ok_or_else(|| Exception::new("KeyError", format!("'{slot}'")))?;
    ship.drag(from.0, from.1, to.0, to.1, "gear_drag_install", "left")?;
    sleep(settle);
    confirm(ship, "install", sleep, keep)
}

/// Drag `slot`'s item onto the hold list and confirm UNINSTALL.
pub fn uninstall(ship: &Ship, ship_name: &str, slot: &str, settle: f64, sleep: &Sleep, keep: Keep) -> Result<(), Exception> {
    let image = ship.capture(30.0)?;
    if !shop_open(Some(&image), None, &crops()) {
        return Err(gear_error("item_shop_not_open"));
    }
    let from = slot_point(&image, ship_name, slot, None).ok_or_else(|| Exception::new("KeyError", format!("'{slot}'")))?;
    let to = centre(&image, HOLD_DROP);
    ship.drag(from.0, from.1, to.0, to.1, "gear_drag_uninstall", "left")?;
    sleep(settle);
    confirm(ship, "uninstall", sleep, keep)
}

/// Docked: open the hold's weapons, then each install / uninstall in turn, a frame after each.
/// Stops at the first step that does not show what it should (GearError), clicking nothing more.
pub struct GearChange {
    core: Core,
    pub ship_name: String,
    pub ops: Vec<Value>,
    pub folder: Option<PathBuf>,
    /// The folder of icons cleared items left (run_gear_change sets it).
    pub carried: Option<PathBuf>,
    pub shots: usize,
    pub settle: f64,
    pub sleep: Sleep,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

fn remove_pngs(folder: &Path) {
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.filter_map(Result::ok) {
            if entry.path().extension().is_some_and(|x| x == "png") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

impl GearChange {
    pub fn new(ship_name: &Value, ops: &Value) -> Result<Self, Exception> {
        let ops = parse_ops(ship_name, ops)?.as_array().cloned().unwrap_or_default();
        let core = Core::new("gear_change");
        core.update(vec![("done", json!([]))]);
        Ok(GearChange { core, ship_name: ship_name.as_str().unwrap_or_default().to_string(), ops, folder: None, carried: None,
                        shots: 0, settle: 1.5, sleep: real_sleep() })
    }

    fn steps(&self, ship: &Arc<Ship>, keep: Keep) -> Result<(), Exception> {
        let (settle, sleep) = (self.settle, &self.sleep);
        open_hold_weapons(ship, settle, sleep)?;
        keep("hold-weapons")?;
        let carried = self.carried.clone().unwrap_or_default();
        for (index, op) in self.ops.iter().enumerate() {
            let label = if op.get("forget").is_some() {
                // The carried set is done with (a switch's fill took what fitted).
                remove_pngs(&carried);
                "forget-carried".to_string()
            } else if let Some(clear) = op.get("clear") {
                let carry = clear.get("carry").and_then(Value::as_str);
                if carry == Some("new") && carried.exists() {
                    remove_pngs(&carried);
                }
                let emptied = clear_slots(ship, &self.ship_name, &strings(&clear["slots"]), settle, sleep,
                                          carry.map(|_| carried.as_path()), keep)?;
                format!("clear-{}", if emptied.is_empty() { "none".into() } else { emptied.join("-") })
            } else if let Some(fill) = op.get("fill") {
                let from_carried = crate::manual_assist::truthy(fill.get("carried"));
                let done = fill_slots(ship, &self.ship_name, fill["type"].as_str().unwrap_or_default(), &strings(&fill["slots"]),
                                      settle, sleep, keep, from_carried.then_some(carried.as_path()))?;
                format!("fill-{}", if done.is_empty() { "none".into() } else { done.join("-") })
            } else if let Some(put) = op.get("install") {
                let slot = put["slot"].as_str().unwrap_or_default();
                install(ship, put["row"].as_i64().unwrap_or_default(), &self.ship_name, slot, settle, sleep, keep)?;
                format!("install-{slot}")
            } else {
                let slot = op["uninstall"]["slot"].as_str().unwrap_or_default();
                uninstall(ship, &self.ship_name, slot, settle, sleep, keep)?;
                format!("uninstall-{slot}")
            };
            self.decide("gear_step", vec![("index", json!(index)), ("step", json!(label))]);
            if let Some(done) = self.core.result().get_mut("done").and_then(Value::as_array_mut) {
                done.push(json!(label));
            }
            keep(&label)?;
        }
        Ok(())
    }
}

impl Program for GearChange {
    fn core(&self) -> &Core {
        &self.core
    }

    fn initial(&self) -> &'static str {
        "run"
    }

    /// Docked: no flight HUD.
    fn hud_watch(&self) -> bool {
        false
    }

    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception> {
        if name != "run" {
            return Err(Exception::new("AttributeError", format!("'GearChange' object has no attribute 'state_{name}'")));
        }
        let (folder, mut shots) = (self.folder.clone(), self.shots);
        let outcome = {
            let mut keep = |label: &str| -> Result<(), Exception> {
                let image = ship.capture(30.0)?;
                keep_frame(folder.as_deref(), &mut shots, &image, label);
                Ok(())
            };
            match self.steps(ship, &mut keep) {
                Err(exc) if exc.kind == "GearError" => {
                    keep("failed")?;
                    Err(exc)
                }
                other => other,
            }
        };
        self.shots = shots;
        match outcome {
            Ok(()) => {}
            Err(exc) if exc.kind == "GearError" => {
                self.decide("gear_failed", vec![("cause", json!(exc.message))]);
                self.core.update(vec![("state", json!("recorded")), ("reason", json!(exc.message))]);
                return Ok(None);
            }
            Err(exc) => return Err(exc),
        }
        self.core.update(vec![("state", json!("recorded")), ("reason", json!("gear_changed"))]);
        Ok(None)
    }
}

/// Docked there is no hull: inputs are gated by the stop file and focus only (as ship_change).
pub fn run_gear_change(output: &Path, ship_name: &Value, ops: &Value, sleep: Option<Sleep>, mut options: RunOptions)
                       -> Result<Map<String, Value>, Exception> {
    let mut program = GearChange::new(ship_name, ops)?;
    if let Some(sleep) = sleep {
        program.sleep = sleep;
    }
    let folder = output.join("frames");
    std::fs::create_dir_all(&folder).map_err(|e| Exception::new("OSError", e.to_string()))?;
    program.folder = Some(folder);
    // Above the runs folder, so a fill in a later run (on another ship) finds what a clear took out:
    // in it, log_retention took the folder for an old run and deleted the icons (live 2026-11-29).
    program.carried = Some(output.parent().and_then(Path::parent).unwrap_or(output).join("gear-carried"));
    options.guard = Some(Arc::new(|_record| true));
    run_program(&mut program, output, options)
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
