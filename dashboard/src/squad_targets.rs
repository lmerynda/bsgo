//! Find squadmates' "select their target" buttons on the native large-HUD frame.
//!
//! A squadmate with a target shows a red crosshair button right of their squad
//! card; clicking it selects that same target. Squad cards fill a fixed grid in the
//! upper left: two columns of five rows, the own ship first, so up to nine
//! squadmates. Each slot's button is matched against the measured button shape
//! (both its red fill and the dark crosshair), searched a few pixels around the
//! slot. Measured on 90 frames from 2026-10-12: buttons score 0.8-1.0 and every
//! empty slot 0.3 or less.
//!
//! The right column's first button sits partly under the selected-target card, so
//! only its visible left part is matched and clicked there.
//!
//! At other client sizes or HUD settings the panel is the native one scaled (see
//! hud_scale.py). Given the measured factor, each slot is resampled to native size
//! and matched the same way, a few pixels wider for the factor's error. Measured
//! on 340 frames at 3840 x 2160 (factor 1.2975): buttons 0.65-0.84, including pale
//! ones over a pink nebula, and every empty slot 0.25 or less.
//!
//! Deviation: `read_squad_targets` takes the image's size from the image; results are JSON maps.

use crate::np::Mask;
use crate::pil::{self, Filter};
use crate::pyjson::{float, round_int, round_to};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

pub const NATIVE_SIZE: (u32, u32) = (2560, 1440);
pub const COLUMNS: [i64; 2] = [312, 802]; // button left edges
pub const ROWS: [i64; 5] = [98, 218, 339, 459, 579]; // button top edges, one per squad card row
pub const COVERED_WIDTH: usize = 38; // visible part of the button under the target card
pub const SEARCH: i64 = 3; // pixels searched around each slot
pub const MIN_SCORE: f64 = 0.6;
pub const SCALED_SEARCH: i64 = 6; // native pixels, at a measured HUD factor
pub const SCALED_MIN_SCORE: f64 = 0.5;

/// 49 x 46 red-fill mask of one button, measured from frame-1791865545799.
const TEMPLATE_ROWS: [&str; 46] = [
    ".........###############################.........",
    ".......##################################........",
    "......################...##################......",
    ".....#################....#################......",
    ".....#################....##################.....",
    "....##################......#################....",
    "....################.........################....",
    "...##############..............###############...",
    "...#############.................#############...",
    "...############...................#############..",
    "...##########......................############..",
    "..###########......###.....##.......###########..",
    "..#########.......####....####.......##########..",
    "..#########.....######....######.....###########.",
    "..#########.....#######...######......##########.",
    "..########......#######...########.....#########.",
    ".########.....#########..#########......#########",
    ".#######......####################......#########",
    ".#######.......##################.......#########",
    "#####...............########................#####",
    "####.................######.................#####",
    "####................########................#####",
    "#####.#............##########...............#####",
    ".#######.........##############............######",
    ".#######......#########..########.......########.",
    ".#########....#########..#########......########.",
    ".#########.....########..#########.....#########.",
    "..#########.....#######...########.....#########.",
    "..#########.....######....######......##########.",
    "..##########.....#####....#####......##########..",
    "..##########.......###....#..........##########..",
    "...##########.......................###########..",
    "...###########.....................###########...",
    "...#############..................############...",
    "...###############..............##############...",
    "...###############.............##############....",
    "....##################......#################....",
    ".....#################....###################....",
    ".....#################....#################......",
    "......#################...#################......",
    "......#################..##################......",
    ".......################..#################.......",
    ".......################.#################........",
    "........#################################........",
    ".........###############################.........",
    "..........#############################..........",
];

pub static TEMPLATE: LazyLock<Mask> = LazyLock::new(|| Mask::from_rows(&TEMPLATE_ROWS, '#'));

/// (slot, column, row, left, top) in squad order; slot 1 is the first squadmate.
pub fn slots() -> Vec<(usize, usize, usize, i64, i64)> {
    let mut found = Vec::new();
    for (column, &left) in COLUMNS.iter().enumerate() {
        for (row, &top) in ROWS.iter().enumerate() {
            if column == 0 && row == 0 {
                continue; // the own ship's card
            }
            found.push((found.len() + 1, column, row, left, top));
        }
    }
    found
}

pub fn red(rgb: &RgbImage) -> Mask {
    Mask::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| {
        let [r, g, b] = rgb.get_pixel(x as u32, y as u32).0.map(i32::from);
        r >= 150 && r - g >= 70 && r - b >= 60 && g >= 40
    })
}

/// Best overlap (IoU) of the template's first `width` columns near (left, top): (score, x, y).
pub fn match_(mask: &Mask, left: i64, top: i64, width: usize, search: i64) -> (f64, i64, i64) {
    let template = TEMPLATE.slice(0, TEMPLATE.height, 0, width);
    let height = template.height;
    let mut best = (0.0, left, top);
    for dy in -search..=search {
        for dx in -search..=search {
            let (y, x) = (top + dy, left + dx);
            if y < 0 || x < 0 || y as usize + height > mask.height || x as usize + width > mask.width {
                continue;
            }
            let patch = mask.slice(y as usize, y as usize + height, x as usize, x as usize + width);
            let union = patch.or(&template).count();
            let score = if union > 0 { patch.and(&template).count() as f64 / union as f64 } else { 0.0 };
            if score > best.0 {
                best = (score, x, y);
            }
        }
    }
    best
}

fn button(slot: usize, column: usize, row: usize, score: f64, point: (i64, i64)) -> Value {
    json!({"slot": slot, "column": column, "row": row, "score": float(round_to(score, 3)), "point": [point.0, point.1]})
}

/// Squadmates whose target can be selected, in squad order, with click points.
///
/// `scale` is the measured HUD factor; without one only the native client is read.
pub fn read_squad_targets(image: &RgbImage, scale: Option<f64>) -> Map<String, Value> {
    if let Some(scale) = scale && !(scale == 1.0 && image.dimensions() == NATIVE_SIZE) {
        return read_scaled(image, scale);
    }
    let mut out = Map::new();
    if image.dimensions() != NATIVE_SIZE {
        out.insert("buttons".into(), json!([]));
        out.insert("reason".into(), json!("squad_layout_unverified"));
        out.insert("slots_checked".into(), json!(0));
        return out;
    }
    let height = ROWS[4] + TEMPLATE.height as i64 + SEARCH + 1;
    let width = COLUMNS[1] + TEMPLATE.width as i64 + SEARCH + 1;
    let mask = red(&pil::crop(image, 0, 0, width, height));
    let mut buttons = Vec::new();
    for (slot, column, row, left, top) in slots() {
        let visible = if (column, row) == (1, 0) { COVERED_WIDTH } else { TEMPLATE.width };
        let (score, x, y) = match_(&mask, left, top, visible, SEARCH);
        if score >= MIN_SCORE {
            buttons.push(button(slot, column, row, score, (x + visible as i64 / 2, y + TEMPLATE.height as i64 / 2)));
        }
    }
    out.insert("buttons".into(), Value::Array(buttons));
    out.insert("reason".into(), Value::Null);
    out.insert("slots_checked".into(), json!(slots().len()));
    out
}

/// Each slot resampled to native size and matched there; points in image pixels.
pub fn read_scaled(image: &RgbImage, scale: f64) -> Map<String, Value> {
    let margin = SCALED_SEARCH + 1;
    let (height, width) = (TEMPLATE.height as i64, TEMPLATE.width as i64);
    let mut buttons = Vec::new();
    for (slot, column, row, left, top) in slots() {
        let b = (left - margin, top - margin, left + width + margin, top + height + margin);
        let at = |v: i64| round_int(v as f64 * scale);
        let patch = pil::resize_rgb(&pil::crop(image, at(b.0), at(b.1), at(b.2), at(b.3)),
                                    (b.2 - b.0) as usize, (b.3 - b.1) as usize, Filter::Box);
        let visible = if (column, row) == (1, 0) { COVERED_WIDTH } else { TEMPLATE.width };
        let (score, x, y) = match_(&red(&patch), margin, margin, visible, SCALED_SEARCH);
        if score >= SCALED_MIN_SCORE {
            let point = (b.0 + x + visible as i64 / 2, b.1 + y + height / 2);
            buttons.push(button(slot, column, row, score, (round_int(point.0 as f64 * scale), round_int(point.1 as f64 * scale))));
        }
    }
    let mut out = Map::new();
    out.insert("buttons".into(), Value::Array(buttons));
    out.insert("reason".into(), Value::Null);
    out.insert("slots_checked".into(), json!(slots().len()));
    out.insert("hud_scale".into(), float(scale));
    out
}
