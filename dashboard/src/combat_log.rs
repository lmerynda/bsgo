//! The game's own record of what a run earned: the chat's Combat Log tab (`combat_log.py`).
//!
//! After a kill the log prints a white line "+ <amount> X <item> (Faction bonus: +<n>)"; the
//! amount already includes the bonus (live: the daily counter rose by exactly it). Damage lines
//! are blue. Quest counters stop at their limit and vanish when done, so this is the record.
//!
//! The lines show only on the Combat Log tab: live, the chat sat on Wing and on System from
//! Oct 31 and 79 rocks went unread with no word said. `RewardLog` clicks the tab when a run
//! starts, reads every capture it is handed, and writes each new line to `rewards.jsonl`.
//! A click only ever lands on a tab row it has read, since a click on empty space steers the ship.
//!
//! Glyphs are cut by empty columns, words by gaps over 0.3 line heights, and digits are matched
//! against templates cut from real 4K damage lines (data/combat-log/damage-digits.png). A glyph
//! that matches no digit closely is not guessed: the line is skipped. An item name is matched
//! as a whole against data/combat-log/reward-words/<name>.png; a line with a name not known yet
//! still counts its amount under None, and its picture is kept in `reward-lines/` to learn from.
//!
//! Deviations: private helpers drop their leading underscore; a reward line is a `RewardLine`
//! (`plain()` is Python's dict); the known item words are a `Words` value the reader is handed
//! (`read_rewards` uses the shipped ones), and `RewardLog` holds its clock, scale detector and
//! words as fields (the Python tests patched module globals). Captures and clicks fail with an
//! error string "<Kind>: <message>", where Python caught any exception; reading a frame cannot
//! fail, so the "unreadable" note is never written.

use crate::hud_scale::detect_scale;
use crate::np::{Mask, pairwise_sum_f32, runs};
use crate::pil::{self, Filter, Plane};
use crate::pyjson::{self, float, round_int};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The chat sits in the HUD's lower left. Its places below are measured on a 4K client, in pixels
/// from that corner, and follow the HUD factor measured from each game (hud_scale::detect_scale):
/// 0.866 at 2560 x 1440, 1.136 on a 2650 x 1883 window, 1.2975 here. `MEASURED_AT` is that 4K factor.
pub const MEASURED_AT: f64 = 1.2975;
/// The chat text column: right of the chat buttons, left of the two round icons at the chat's right
/// edge (inside the box they merged the last lines into one) and above the news ticker.
pub const LOG_BOX: (f64, f64, f64, f64) = (105., 680., 800., 170.); // left, top above the bottom edge, right, bottom above it
/// Digit template images and the damage values of their lines, top to bottom ("You deal <value> ...").
/// The number is the word at the given place: 2 in a damage line, 1 in a reward line ("+ <value> X ...").
/// The third set was cut from a 4K HUD of 1.51 (live 2026-12-23: its 5 missed the match at some factors).
/// The glyphs rasterize differently per HUD size: the second set was cut from a HUD of 1.01 at
/// 2560 x 1440 (live 2026-11-22: the first set read "247" as "24?" and nothing at all at 1.0165).
pub const TEMPLATE_SETS: [(&str, usize, &[i64]); 3] = [
    ("damage-digits.png", 2, &[231, 244, 315, 193, 182, 506, 256, 276, 218, 222, 213, 135, 137]),
    ("damage-digits-hud101.png", 2, &[58, 274, 260, 142, 143, 62, 101, 69, 40, 52, 150, 200, 134, 62]),
    ("reward-digits-hud151.png", 1, &[563, 35, 17, 10, 3, 115, 3, 563, 35, 17, 10, 3, 115, 3]),
];
/// The chat's tabs: the tab shown is filled salmon, the others near black.
pub const TABS: [(&str, (f64, f64)); 4] = [("system", (100., 265.)), ("squadron", (265., 468.)), ("wing", (468., 685.)),
                                            ("combat_log", (685., 890.))];
pub const TAB_ROW: (f64, f64) = (130., 89.); // top and bottom above the frame's bottom edge
pub const TAB_FILLED: f64 = 0.8;
pub const TAB_EMPTY: f64 = 0.2;
pub const GLYPH: (usize, usize) = (12, 18);
pub const WORD: (usize, usize) = (64, 16);
pub const WORD_MATCH: f64 = 0.16; // mean absolute difference to the nearest known item name
pub const KEEP_LINES: usize = 20; // pictures of lines with an unknown item, per run
pub const REMEASURE: f64 = 60.; // seconds between measures of the HUD factor
pub const MATCH: f64 = 0.18; // mean absolute difference to the nearest digit template

fn data_dir() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets").join("data").join("combat-log")
}

/// A float32 raster, row-major: `np.asarray(..., dtype=np.float32) / 255`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Shape {
    fn from_plane(plane: &Plane) -> Shape {
        Shape { width: plane.width, height: plane.height, data: plane.data.iter().map(|&v| v as f32 / 255f32).collect() }
    }

    /// A word's saved picture.
    pub fn load(path: &Path) -> Shape {
        Shape::from_plane(&gray(path))
    }

    /// `float(np.abs(self - other).mean())`.
    pub fn difference(&self, other: &Shape) -> f64 {
        let differences: Vec<f32> = self.data.iter().zip(&other.data).map(|(a, b)| (a - b).abs()).collect();
        (pairwise_sum_f32(&differences) / differences.len() as f32) as f64
    }

    /// `self[y0:y1, x0:x1].mean()` of a strided float32 view: each row summed, rows added in order.
    fn mean(&self, y0: usize, y1: usize, x0: usize, x1: usize) -> f32 {
        let mut total = 0f32;
        for y in y0..y1 {
            total += pairwise_sum_f32(&self.data[y * self.width + x0..y * self.width + x1]);
        }
        total / ((y1 - y0) * (x1 - x0)) as f32
    }
}

/// A PNG as `convert("L")`.
fn gray(path: &Path) -> Plane {
    match image::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())) {
        image::DynamicImage::ImageLuma8(g) => Plane::from_gray(&g),
        other => pil::convert_l(&other.to_rgb8()),
    }
}

/// (reward ink, white ink): blue text or white text, and the white alone.
pub fn ink(image: &RgbImage) -> (Mask, Mask) {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let mut both = Vec::with_capacity(width * height);
    let mut whites = Vec::with_capacity(width * height);
    for p in image.pixels() {
        let [r, g, b] = p.0.map(|v| v as i16);
        let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
        let white = lo > 150 && hi - lo < 50;
        both.push((b > 150 && b > r + 40) || white);
        whites.push(white);
    }
    (Mask { width, height, data: both }, Mask { width, height, data: whites })
}

/// Text lines: runs of rows with more than one ink pixel, `minimum` to 3 x `minimum` tall.
pub fn lines(ink: &Mask, minimum: usize) -> Vec<(usize, usize)> {
    let rows: Vec<bool> = ink.row_counts().iter().map(|&c| c > 1).collect();
    runs(&rows).into_iter().filter(|(start, end)| minimum <= end - start && end - start <= 3 * minimum).collect()
}

pub type Word = Vec<(usize, usize)>;

/// The line's glyphs (runs of inked columns) grouped into words by gaps over 0.3 line heights.
pub fn words(ink: &Mask, top: usize, bottom: usize) -> Vec<Word> {
    let glyphs = runs(&ink.rows(top, bottom).any_columns());
    let mut words: Vec<Word> = Vec::new();
    let mut current: Word = Vec::new();
    for glyph in glyphs {
        if let Some(last) = current.last() && (glyph.0 - last.1) as f64 > 0.3 * (bottom - top) as f64 {
            words.push(std::mem::take(&mut current));
        }
        current.push(glyph);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// A mask's ink cut to its edges and resized to `size` (BILINEAR), as float32 / 255.
fn resized(mask: &Mask, size: (usize, usize)) -> Option<Shape> {
    let mask = mask.trim()?;
    Some(Shape::from_plane(&pil::resize(&pil::plane_from_mask(&mask), size.0, size.1, Filter::Bilinear)))
}

pub fn shape(mask: &Mask) -> Option<Shape> {
    resized(mask, GLYPH)
}

/// A word's ink cut to its edges and resized to `WORD`, as the templates are kept.
pub fn word_shape(mask: &Mask) -> Option<Shape> {
    resized(mask, WORD)
}

/// digit -> its mean shape in each template set, in the order the digits were first seen.
pub type Templates = Vec<(char, Vec<Shape>)>;

fn load_templates() -> Templates {
    let mut templates: Templates = Vec::new();
    for (name, at, values) in TEMPLATE_SETS {
        let path = data_dir().join(name);
        let image = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8();
        let (ink, _) = ink(&image);
        let mut samples: Vec<(char, Vec<Shape>)> = Vec::new();
        let found = lines(&ink, 12);
        assert!(found.len() == values.len(), "RuntimeError: combat log digit templates do not match their values: {name}");
        for (&(top, bottom), value) in found.iter().zip(values) {
            let number = &words(&ink, top, bottom)[at];
            for (digit, &(left, right)) in value.to_string().chars().zip(number) {
                let sample = shape(&ink.slice(top, bottom, left, right)).expect("template digit ink");
                match samples.iter_mut().find(|(d, _)| *d == digit) {
                    Some(entry) => entry.1.push(sample),
                    None => samples.push((digit, vec![sample])),
                }
            }
        }
        for (digit, shapes) in samples {
            // np.mean(shapes, axis=0): float32 sums in order, then one float32 division.
            let mut mean = shapes[0].clone();
            for other in &shapes[1..] {
                for (m, v) in mean.data.iter_mut().zip(&other.data) {
                    *m += v;
                }
            }
            for m in mean.data.iter_mut() {
                *m /= shapes.len() as f32;
            }
            match templates.iter_mut().find(|(d, _)| *d == digit) {
                Some(entry) => entry.1.push(mean),
                None => templates.push((digit, vec![mean])),
            }
        }
    }
    templates
}

pub static TEMPLATES: LazyLock<Templates> = LazyLock::new(load_templates);

pub fn digit(shape: Option<&Shape>, templates: &Templates) -> Option<char> {
    let shape = shape?;
    let mut best: Option<(char, f64)> = None;
    for (digit, shapes) in templates {
        let error = shapes.iter().map(|t| t.difference(shape)).fold(f64::INFINITY, f64::min);
        if best.is_none_or(|(_, e)| error < e) {
            best = Some((*digit, error));
        }
    }
    best.filter(|(_, e)| *e <= MATCH).map(|(d, _)| d)
}

/// A cross: ink along the middle row and the middle column, little in the corners.
pub fn plus(shape: Option<&Shape>) -> bool {
    let Some(shape) = shape else { return false };
    let (h, w) = (shape.height, shape.width);
    // numpy slices `[-h//4:]` floor-divide the negative: the bottom corners are a row taller.
    let (top, left, bottom, right) = (h / 4, w / 4, h - h.div_ceil(4), w - w.div_ceil(4));
    let corners = (shape.mean(0, top, 0, left) + shape.mean(0, top, right, w)
                   + shape.mean(bottom, h, 0, left) + shape.mean(bottom, h, right, w)) / 4f32;
    // Thin strokes, faint once resized and a little off centre: how much of the width and height
    // the middle third inks at all (live: a HUD of 1.136 read too faint for a mean of its values).
    let inked = Mask { width: w, height: h, data: shape.data.iter().map(|&v| v > 0.4f32).collect() };
    let across = inked.rows(h / 3, h - h / 3).any_columns();
    let down = inked.columns(w / 3, w - w / 3).any_rows();
    let share = |v: &[bool]| v.iter().filter(|&&x| x).count() as f64 / v.len() as f64;
    share(&across) > 0.8 && share(&down) > 0.8 && corners < 0.2f32
}

/// item name -> its word shapes, in the order of the sorted file names.
pub type Words = Vec<(String, Vec<Shape>)>;

/// "Titanium-hud101.png" is Titanium as a HUD of 1.01 draws it: there the T's thin bar is too
/// faint to count as ink. "Water-2560.png" is Water at 2560 x 1440 (HUD 1.0), averaged over
/// every height in the log: live 2026-12-06 Water lines at some heights resampled just past the
/// match and counted with no name.
fn load_known_words() -> Words {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(data_dir().join("reward-words")).expect("reward-words")
        .map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "png")).collect();
    paths.sort();
    let mut words: Words = Vec::new();
    for path in paths {
        let stem = path.file_stem().unwrap().to_string_lossy();
        let name = stem.split('-').next().unwrap().to_string();
        let word = Shape::from_plane(&gray(&path));
        match words.iter_mut().find(|(n, _)| *n == name) {
            Some(entry) => entry.1.push(word),
            None => words.push((name, vec![word])),
        }
    }
    words
}

pub static KNOWN_WORDS: LazyLock<Words> = LazyLock::new(load_known_words);

/// (amount, index of the item's word) of "+ 118 X Cubits", or None. A narrow 1 can read as a
/// word of its own (live: 118 read as 1), so digits run on up to the lone "X"; a line with any
/// glyph between them that is not a digit, or with no "X", is skipped rather than guessed.
pub fn amount(ink: &Mask, top: usize, bottom: usize, words: &[Word], templates: &Templates) -> Option<(i64, usize)> {
    let mut digits = String::new();
    for (index, word) in words.iter().enumerate().skip(1) {
        let read: Vec<Option<char>> = word.iter().map(|&(a, b)| digit(shape(&ink.slice(top, bottom, a, b)).as_ref(), templates)).collect();
        if read.iter().all(Option::is_some) {
            digits.extend(read.into_iter().flatten());
        } else if word.len() == 1 && !digits.is_empty() && index + 1 < words.len() {
            return Some((digits.parse().unwrap_or(i64::MAX), index + 1));
        } else {
            return None;
        }
    }
    None
}

/// The known item name the glyphs from the item's first one spell, or None. Word gaps follow
/// the HUD size (live 2026-11-22: at 1.01 the T of "Titanium" stood apart, at 1.0165 the word ran
/// into "(Booster"), so each run of 1 to 12 glyphs from the first is tried and the best fit wins.
/// Each run starts at `left`, just past the "X": a thin T bar can fall outside its glyph's columns.
pub fn item(ink: &Mask, top: usize, bottom: usize, glyphs: &[(usize, usize)], left: usize, words: &Words) -> Option<String> {
    let mut known: Vec<(&str, f64)> = Vec::new();
    for end in glyphs.iter().take(12) {
        let Some(shape) = word_shape(&ink.slice(top, bottom, left, end.1)) else { continue };
        for (name, shapes) in words {
            let previous = known.iter().find(|(n, _)| n == name).map_or(1., |(_, e)| *e);
            let error = shapes.iter().map(|w| w.difference(&shape)).fold(previous, f64::min);
            match known.iter_mut().find(|(n, _)| n == name) {
                Some(entry) => entry.1 = error,
                None => known.push((name, error)),
            }
        }
    }
    let best = known.iter().fold(None, |best: Option<&(&str, f64)>, k| if best.is_none_or(|b| k.1 < b.1) { Some(k) } else { best });
    best.filter(|(_, e)| *e <= WORD_MATCH).map(|(n, _)| n.to_string())
}

/// Pixels here per measured pixel: from the HUD factor, else (not measured yet) the frame's
/// height, which the game's own HUD follows.
pub fn factor(image: &RgbImage, scale: Option<f64>) -> f64 {
    match scale {
        Some(scale) if scale != 0. => scale / MEASURED_AT,
        _ => image.height() as f64 / 2160.,
    }
}

/// The chat panel's right and top edge in pixels of this frame: its round icons and scroll frame
/// included, and a line's room above the log. It takes every click on it.
pub fn panel(image: &RgbImage, scale: Option<f64>) -> (f64, f64) {
    let k = factor(image, scale);
    (900. * k, image.height() as f64 - (LOG_BOX.1 + 60.) * k)
}

/// Which chat tab shows, by its salmon fill: "combat_log", "wing", ...; None when the row
/// does not read as one filled tab among empty ones (chat hidden, another layout).
pub fn active_tab(image: &RgbImage, scale: Option<f64>) -> Option<&'static str> {
    let (k, height) = (factor(image, scale), image.height() as i64);
    let row = pil::crop(image, 0, height - round_int(TAB_ROW.0 * k), round_int(900. * k), height - round_int(TAB_ROW.1 * k));
    let filled = Mask { width: row.width() as usize, height: row.height() as usize,
                        data: row.pixels().map(|p| p.0[0] > 170 && p.0[1] > 50 && p.0[1] < 140).collect() };
    let shares: Vec<(&str, f64)> = TABS.iter().map(|&(name, (left, right))| {
        let (x0, x1) = (round_int((left + 8.) * k).max(0) as usize, round_int((right - 8.) * k).max(0) as usize);
        (name, filled.columns(x0, x1).mean())
    }).collect();
    let full: Vec<&str> = shares.iter().filter(|(_, s)| *s >= TAB_FILLED).map(|(n, _)| *n).collect();
    (full.len() == 1 && shares.iter().all(|(n, s)| *n == full[0] || *s < TAB_EMPTY)).then(|| full[0])
}

pub fn combat_log_tab_point(image: &RgbImage, scale: Option<f64>) -> (i64, i64) {
    let (k, (left, right)) = (factor(image, scale), TABS[3].1);
    (round_int((left + right) / 2. * k), image.height() as i64 - round_int((TAB_ROW.0 + TAB_ROW.1) / 2. * k))
}

/// The log box's corners in `image`.
pub fn log_origin(image: &RgbImage, scale: Option<f64>) -> (i64, i64, i64, i64) {
    let (k, height) = (factor(image, scale), image.height() as i64);
    let (left, top, right, bottom) = LOG_BOX;
    (round_int(left * k), height - round_int(top * k), round_int(right * k), height - round_int(bottom * k))
}

/// The log box, brought to its measured size.
pub fn log_crop(image: &RgbImage, scale: Option<f64>) -> RgbImage {
    let (x0, y0, x1, y1) = log_origin(image, scale);
    let (crop, k) = (pil::crop(image, x0, y0, x1, y1), factor(image, scale));
    if (k - 1.).abs() > 0.01 {
        let size = (round_int(crop.width() as f64 / k) as usize, round_int(crop.height() as f64 / k) as usize);
        return pil::resize_rgb(&crop, size.0, size.1, Filter::Bicubic);
    }
    crop
}

/// A reward line: `top` is its place in the log at its measured size; `seen` is set once the
/// line counts (the clock's time).
#[derive(Clone, Debug, PartialEq)]
pub struct RewardLine {
    pub amount: i64,
    pub item: Option<String>,
    pub top: usize,
    pub bottom: usize,
    pub seen: Option<f64>,
}

impl RewardLine {
    pub fn plain(&self) -> Value {
        let mut out = Map::new();
        out.insert("amount".into(), json!(self.amount));
        out.insert("item".into(), json!(self.item));
        out.insert("top".into(), json!(self.top));
        out.insert("bottom".into(), json!(self.bottom));
        if let Some(seen) = self.seen {
            out.insert("seen".into(), float(seen));
        }
        Value::Object(out)
    }
}

/// The reward lines in the visible log, top to bottom: {"amount", "item", "top", "bottom"}.
/// `top` is the line's place in the log at its measured size: lines only ever scroll up. The log
/// is brought to that size first, as the digit templates are (read at their own size, an 8 and
/// the "+" failed from a HUD of 0.87). Half that size is too small to tell every digit: such a
/// line is skipped, not guessed.
pub fn read_rewards(image: &RgbImage, scale: Option<f64>) -> Vec<RewardLine> {
    read_rewards_with(image, scale, &KNOWN_WORDS)
}

/// `read_rewards` matching item names against `known` words.
pub fn read_rewards_with(image: &RgbImage, scale: Option<f64>, known: &Words) -> Vec<RewardLine> {
    let crop = log_crop(image, scale);
    let (ink, white) = ink(&crop);
    let mut found = Vec::new();
    for (line_top, line_bottom) in lines(&ink, 12) {
        if (white.rows(line_top, line_bottom).count() as f64) < 0.6 * ink.rows(line_top, line_bottom).count() as f64 {
            continue; // damage and system lines are blue
        }
        let words = words(&ink, line_top, line_bottom);
        if words.len() < 3 || words[0].len() != 1 {
            continue;
        }
        let (a, b) = words[0][0];
        if !plus(shape(&ink.slice(line_top, line_bottom, a, b)).as_ref()) {
            continue;
        }
        if let Some((value, at)) = amount(&ink, line_top, line_bottom, &words, &TEMPLATES) {
            let glyphs: Vec<(usize, usize)> = words[at..].iter().flatten().copied().collect();
            let left = words[at - 1][words[at - 1].len() - 1].1 + 1;
            found.push(RewardLine { amount: value, item: item(&ink, line_top, line_bottom, &glyphs, left, known),
                                    top: line_top, bottom: line_bottom, seen: None });
        }
    }
    found
}

pub fn red(crop: &RgbImage) -> Mask {
    Mask { width: crop.width() as usize, height: crop.height() as usize, data: crop.pixels().map(|p| {
        let [r, g, b] = p.0.map(|v| v as i16);
        r > 150 && r > g + 90 && r > b + 90
    }).collect() }
}

static RAM_WORD: LazyLock<Shape> = LazyLock::new(|| Shape::load(&data_dir().join("ram-words").join("asteroid.png")));

/// Whether the log's newest red line starts with "Asteroid": "Asteroid deals 2462 damage to
/// you" is a collision, not an attack. Live in Hatir, an approach braked at 998 m at 30 m/s
/// hit a rock for 2462 and the run retreated, at full throttle, through the field.
/// Damage taken is red, an attacker's too, so a newer red line means the hit was not the
/// rock (a red nebula's patch is no word: the run stops as before). Lines in other colours
/// under it say nothing: live 2026-12-15, a rock hit the ship
/// for 2290 while it mined and scanned in place, three "You deal" and four scan lines came in
/// before the hull was read, and the run ended as under attack.
pub fn rammed(image: &RgbImage, scale: Option<f64>) -> bool {
    let mut red = red(&log_crop(image, scale));
    // The chat's red frame under the log is no line: a row red nearly all across is cleared
    // (live 2026-12-15, the input box's frame came last and "Asteroid deals 2467" went unread).
    let width = red.width;
    for (row, count) in red.row_counts().into_iter().enumerate() {
        if count as f64 > 0.8 * width as f64 {
            red.fill(row, row + 1, 0, width, false);
        }
    }
    // Nor is the log box's red border at its left edge: red running down a column for over three
    // line heights is no glyph (live 2026-12-15, the border kept every row inked, the log read
    // as one band, "Asteroid deals 2801" went unread and a ram ended the run as under attack).
    let (height, tall) = (red.height, 3 * 12);
    for column in 0..width {
        let mut start = None;
        for row in 0..=height {
            let inked = row < height && red.data[row * width + column];
            match (inked, start) {
                (true, None) => start = Some(row),
                (false, Some(from)) => {
                    if row - from > tall {
                        red.fill(from, row, column, column + 1, false);
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }
    // Lines are found on the red pixels alone: over a lit rock the log's rows of all colours run
    // together into one band too tall for a line (live 2026-12-15, "Asteroid deals 2741").
    // A line is ink across the log: the chat box's frame under it shows as short red bits of
    // line height at its left edge (live 2026-12-15, under "Asteroid deals 2801").
    let wide = |&&(top, bottom): &&(usize, usize)| red.rows(top, bottom).any_columns().iter().filter(|c| **c).count() * 10 >= width;
    let Some(&(top, bottom)) = lines(&red, 12).iter().filter(wide).last() else { return false };
    let words = words(&red, top, bottom);
    let shape = words.first().and_then(|w| word_shape(&red.slice(top, bottom, w[0].0, w[w.len() - 1].1)));
    shape.is_some_and(|s| RAM_WORD.difference(&s) <= WORD_MATCH)
}

pub type Capture<'a> = &'a mut dyn FnMut() -> Result<Option<RgbImage>, String>;
pub type Click<'a> = &'a mut dyn FnMut(i64, i64) -> Result<(), String>;

/// The kind of an error string "<Kind>: <message>" (Python's `type(exc).__name__`).
fn kind(error: &str) -> &str {
    error.split(": ").next().unwrap_or(error)
}

/// One run's rewards. Hand it every capture (`tapped` wraps the run's frame source); a line
/// is new when it was not in the image before at the same place or higher up. What the log
/// showed before the run, or before the tab came back, is not counted.
pub struct RewardLog {
    pub directory: PathBuf,
    pub every: f64,
    pub previous: Option<Vec<RewardLine>>,
    pub looked: f64,
    pub newest: Option<f64>, // when the newest frame read was taken (the clock's time)
    pub totals: Vec<(Option<String>, i64)>,
    pub unclaimed: Vec<RewardLine>,
    pub lines: usize,
    pub status: Map<String, Value>,
    /// switch()'s click is due while the tab has not read yet: ensure() is handed it again.
    pub click: bool,
    /// Between `switch_read` and `switch_done`: the start frame's HUD factor.
    pub switching: Option<Option<f64>>,
    /// Between `ensure_read` and `ensure_clicked`: the tab that read.
    pub ensuring: Option<&'static str>,
    pub kept: usize,
    pub mismatches: usize,
    pub measured: f64,
    /// `time.monotonic`.
    pub clock: Box<dyn Fn() -> f64 + Send>,
    /// The HUD factor of a frame (`hud_scale::detect_scale`).
    pub detect: Box<dyn FnMut(&RgbImage) -> Option<f64> + Send>,
    pub remeasure: f64,
    pub words: &'static Words,
}

impl RewardLog {
    pub fn new(directory: impl Into<PathBuf>, every: f64) -> Self {
        let mut status = Map::new();
        status.insert("tab_at_start".into(), Value::Null);
        status.insert("switched".into(), json!(false));
        status.insert("tab_left".into(), json!(0));
        status.insert("hud_scale".into(), Value::Null);
        RewardLog { directory: directory.into(), every, previous: None, looked: 0., newest: None, totals: Vec::new(),
                    unclaimed: Vec::new(), lines: 0, status, click: false, switching: None, ensuring: None, kept: 0, mismatches: 0, measured: 0.,
                    clock: Box::new(crate::clock::monotonic), detect: Box::new(|image| detect_scale(image).0),
                    remeasure: REMEASURE, words: &KNOWN_WORDS }
    }

    fn now() -> Value {
        let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |d| d.as_secs_f64());
        float(pyjson::round_to(seconds, 1))
    }

    fn write(&self, pairs: Vec<(&str, Value)>) {
        let mut row = Map::new();
        row.insert("at".into(), Self::now());
        for (k, v) in pairs {
            row.insert(k.into(), v);
        }
        let Ok(text) = pyjson::dumps(&Value::Object(row), pyjson::DEFAULT) else { return };
        // A reading only: never ends a run.
        let _ = std::fs::create_dir_all(&self.directory).and_then(|_| {
            use std::io::Write;
            let mut out = std::fs::OpenOptions::new().create(true).append(true).open(self.directory.join("rewards.jsonl"))?;
            out.write_all((text + "\n").as_bytes())
        });
    }

    fn status_pairs(&self) -> Vec<(&str, Value)> {
        self.status.iter().map(|(k, v)| (k.as_str(), v.clone())).collect()
    }

    pub fn hud_scale(&self) -> Option<f64> {
        self.status["hud_scale"].as_f64()
    }

    /// The HUD factor measured off the game, again every `remeasure` s: the player may change it.
    /// Unmeasured (a menu, no own card in view) the last one holds.
    fn scale(&mut self, image: &RgbImage) -> Option<f64> {
        if self.hud_scale().is_none() || (self.clock)() - self.measured >= self.remeasure {
            let scale = (self.detect)(image);
            self.measured = (self.clock)();
            if let Some(scale) = scale.filter(|&s| s != 0.) {
                self.status.insert("hud_scale".into(), float(scale));
            }
        }
        self.hud_scale()
    }

    /// Reads `image`, taken at `taken` (the clock's time), unless one was read within `every` s.
    /// A scan pass hands it each of its frames too.
    pub fn offer(&mut self, image: Option<&RgbImage>, taken: f64) {
        if let Some(image) = image && (self.clock)() - self.looked >= self.every {
            self.see(image, Some(taken));
        }
    }

    /// Reads `image`; the new lines. Never fails: a reading must not end a run.
    ///
    /// A frame taken before the newest one read is passed over: its lines sit lower, as new ones
    /// would. Live 2026-12-05, with a scan pass's frames read beside the run's own, an older frame
    /// came after a newer one and two Tylium lines (7711, 8445) counted twice each.
    pub fn see(&mut self, image: &RgbImage, taken: Option<f64>) -> Vec<RewardLine> {
        if let Some(taken) = taken {
            if self.newest.is_some_and(|newest| taken < newest) {
                return Vec::new();
            }
            self.newest = Some(taken);
        }
        self.looked = (self.clock)();
        let scale = self.scale(image);
        let tab = active_tab(image, scale);
        if let Some(tab) = tab.filter(|t| *t != "combat_log") {
            if self.previous.is_some() {
                let left = self.status["tab_left"].as_i64().unwrap() + 1;
                self.status.insert("tab_left".into(), json!(left));
                self.write(vec![("note", json!("tab_left")), ("tab", json!(tab))]);
            }
            self.previous = None;
            return Vec::new();
        }
        let mut lines = read_rewards_with(image, scale, self.words);
        let Some(previous) = self.previous.take() else {
            self.previous = Some(lines);
            return Vec::new();
        };
        if lines.is_empty() && !previous.is_empty() {
            // Reward lines only scroll: a log that showed some and now none is hidden, not empty.
            // Live in Hatir, the galaxy map of a beacon jump hid it, and every line in view when
            // it came back counted again (one 2742 three times).
            self.previous = Some(previous);
            return Vec::new();
        }
        let (start, seen_to) = Self::overlap(&previous, &lines);
        if start == 0 && previous.len() > 1 && lines.len() > 1 && self.mismatches < KEEP_LINES {
            // Nothing in view lines up with the frame before: all of it counts. Kept to check.
            // One line before and after is the usual case while mining: a rock's damage lines
            // push the last reward out of view.
            self.mismatches += 1;
            self.write(vec![("note", json!("no_overlap")), ("before", json!(previous.iter().map(|l| l.amount).collect::<Vec<_>>())),
                            ("now", json!(lines.iter().map(|l| l.amount).collect::<Vec<_>>()))]);
            let (x0, y0, x1, y1) = log_origin(image, scale);
            let folder = self.directory.join("reward-lines");
            if std::fs::create_dir_all(&folder).is_ok() {
                let _ = pil::crop(image, x0, y0, x1, y1).save(folder.join(format!("no-overlap-{:02}.png", self.mismatches)));
            }
        }
        let new_count = lines.len() - start;
        for index in start..lines.len() {
            self.record(&mut lines[index], image, scale);
        }
        let new = lines[start..].to_vec();
        // The newest lines before, not read on this frame and nothing after them: kept, so they do
        // not count again once they read.
        if start > 0 && new_count == 0 {
            lines.extend_from_slice(&previous[seen_to..]);
        }
        self.previous = Some(lines);
        new
    }

    /// Where the new lines start in `now`, and where the run they follow ends in `before`: after
    /// the longest run of `before`'s lines found in it, each scrolled up or still. Its newest lines
    /// need not be in it: live 2026-12-10 the newest line did not read on one frame, and both
    /// lines counted again when it did. Lines above that run do not matter: live in
    /// Hatir, a top line that read differently on one frame made every line under it count
    /// again (one 3311 six times). An item name that did not read on one of the two frames
    /// matches any: live at 2560, one "Water" read as unknown for a frame and counted twice.
    /// Still means less than half a line lower: the HUD factor is measured again every minute,
    /// and live in Hatir a factor 0.1% larger put the same "+ 1526 X Water" a pixel lower, and it
    /// counted six times. A new line comes a whole line lower.
    pub fn overlap(before: &[RewardLine], now: &[RewardLine]) -> (usize, usize) {
        let same = |old: &RewardLine, line: &RewardLine| {
            let slack = (old.bottom as f64 - old.top as f64) / 2.;
            old.amount == line.amount && line.top as f64 <= old.top as f64 + slack
                && (old.item == line.item || old.item.is_none() || line.item.is_none())
        };
        let mut best = (0, 0, before.len()); // (lines matched, where the new ones start, where they end in before)
        for end in (1..=now.len()).rev() {
            for upto in (1..=before.len()).rev() {
                for count in ((best.0 + 1)..=upto.min(end)).rev() {
                    if before[upto - count..upto].iter().zip(&now[end - count..end]).all(|(o, l)| same(o, l)) {
                        best = (count, end, upto);
                        break;
                    }
                }
            }
        }
        (best.1, best.2)
    }

    fn record(&mut self, line: &mut RewardLine, image: &RgbImage, scale: Option<f64>) {
        line.seen = Some((self.clock)());
        match self.totals.iter_mut().find(|(item, _)| *item == line.item) {
            Some(entry) => entry.1 += line.amount,
            None => self.totals.push((line.item.clone(), line.amount)),
        }
        self.lines += 1;
        self.unclaimed.push(line.clone());
        self.write(vec![("amount", json!(line.amount)), ("item", json!(line.item))]);
        if line.item.is_none() && self.kept < KEEP_LINES {
            self.kept += 1;
            let (left, y, right, _) = log_origin(image, scale);
            let k = factor(image, scale);
            let folder = self.directory.join("reward-lines");
            if std::fs::create_dir_all(&folder).is_ok() {
                let crop = pil::crop(image, left, y + round_int(line.top as f64 * k) - 2, right, y + round_int(line.bottom as f64 * k) + 2);
                let _ = crop.save(folder.join(format!("{:02}-{}.png", self.kept, line.amount)));
            }
        }
    }

    /// The oldest line of `item` (or of an unknown item) no rock has taken yet, else the oldest
    /// line of any item, or None. A rock's scan colour can misread: live 2026-12-05 Water and
    /// Titanium rocks read as Tylium, found no Tylium line, and a later Titanium rock took the
    /// stale line instead of its own. A line seen more than `within` s ago no rock takes.
    pub fn claim(&mut self, item: Option<&str>, within: f64) -> Option<RewardLine> {
        let now = (self.clock)();
        self.unclaimed.retain(|line| now - line.seen.unwrap_or(now) <= within);
        if let Some(index) = self.unclaimed.iter().position(|line| line.item.is_none() || line.item.as_deref() == item) {
            return Some(self.unclaimed.remove(index));
        }
        (!self.unclaimed.is_empty()).then(|| self.unclaimed.remove(0))
    }

    /// At a run's start: the Combat Log tab, clicked only on a tab row that reads. Nothing here
    /// ends a run: a reading must not, and a dispatcher or capture that really failed says so at
    /// the run's next step (a refused click may be a stop just come in).
    pub fn switch(&mut self, capture: Capture, click: Click, settle: f64) {
        let first = capture();
        if let Some((x, y)) = self.switch_read(first) {
            if self.switch_clicked(click(x, y)) {
                std::thread::sleep(std::time::Duration::from_secs_f64(settle));
                let second = capture();
                self.switch_done(second);
            }
        }
    }

    /// switch() a step at a time, for a caller whose own capture and click reach this log (a run's
    /// tapped frame offers each image to it, also inside switch()): the start's capture read; the
    /// tab's point when it is to be clicked, the caller then hands the click's outcome to
    /// `switch_clicked` and, when that says so, waits the settle and captures for `switch_done`.
    pub fn switch_read(&mut self, first: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        let image = match first {
            Ok(image) => image,
            Err(error) => {
                self.switch_failed(&error);
                self.switch_end(None);
                return None;
            }
        };
        let scale = match &image { Some(i) => self.scale(i), None => None };
        let tab = image.as_ref().and_then(|i| active_tab(i, scale));
        self.status.insert("tab_at_start".into(), json!(tab));
        self.click = tab.is_none();
        if let (Some(tab), Some(frame)) = (tab, &image) {
            if tab != "combat_log" {
                self.switching = Some(scale);
                return Some(combat_log_tab_point(frame, scale));
            }
        }
        self.switch_end(image);
        None
    }

    /// The start's click went through (then a capture is due for `switch_done`), or failed.
    pub fn switch_clicked(&mut self, clicked: Result<(), String>) -> bool {
        match clicked {
            Ok(()) => {
                self.status.insert("switched".into(), json!(true));
                true
            }
            Err(error) => {
                self.switching = None;
                self.switch_failed(&error);
                self.switch_end(None);
                false
            }
        }
    }

    /// The capture after the start's click and its settle.
    pub fn switch_done(&mut self, second: Result<Option<RgbImage>, String>) {
        let scale = self.switching.take().flatten();
        match second {
            Ok(image) => {
                self.status.insert("tab_after_switch".into(), json!(image.as_ref().and_then(|i| active_tab(i, scale))));
                self.switch_end(image);
            }
            Err(error) => {
                self.switch_failed(&error);
                self.switch_end(None);
            }
        }
    }

    fn switch_failed(&mut self, error: &str) {
        self.status.insert("switch_failed".into(), json!(error.chars().take(80).collect::<String>()));
    }

    fn switch_end(&mut self, image: Option<RgbImage>) {
        let mut row = vec![("note", json!("start"))];
        row.extend(self.status_pairs());
        self.write(row);
        self.previous = None;
        if let Some(image) = image {
            self.see(&image, None);
        }
    }

    /// At a run's safe step: the Combat Log tab, when the tab did not read at the start. Live
    /// 2026-12-08, right after the game window was fitted, the start frame read no tab, the run
    /// never switched, and the Squadron tab hid every reward line: each rock was skipped as
    /// no_reward. Once the tab reads (Combat Log, or another one clicked away) this does nothing.
    pub fn ensure(&mut self, capture: Capture, click: Click) {
        if !self.click {
            return;
        }
        let image = capture();
        if let Some((x, y)) = self.ensure_read(image) {
            self.ensure_clicked(click(x, y));
        }
    }

    /// ensure() a step at a time (see `switch_read`), called only while `click` is due: the tab's
    /// point when it is to be clicked, the click's outcome then handed to `ensure_clicked`.
    pub fn ensure_read(&mut self, image: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        let image = match image {
            Ok(Some(image)) => image,
            Ok(None) => return None,
            Err(error) => {
                self.switch_failed(&error);
                return None;
            }
        };
        let scale = self.scale(&image);
        let tab = active_tab(&image, scale)?;
        self.click = false;
        if tab != "combat_log" {
            self.ensuring = Some(tab);
            return Some(combat_log_tab_point(&image, self.hud_scale()));
        }
        self.write(vec![("note", json!("late_switch")), ("tab", json!(tab))]);
        self.previous = None;
        None
    }

    pub fn ensure_clicked(&mut self, clicked: Result<(), String>) {
        let tab = self.ensuring.take();
        match clicked {
            Ok(()) => {
                self.status.insert("switched".into(), json!(true));
                self.write(vec![("note", json!("late_switch")), ("tab", json!(tab))]);
                self.previous = None;
            }
            Err(error) => self.switch_failed(&error),
        }
    }

    /// The run's rewards, after a last look: a kill just before the stop has its line by now.
    pub fn summary(&mut self, frame: Option<Capture>) -> Value {
        if let Some(frame) = frame {
            match frame() {
                Ok(Some(image)) => {
                    self.see(&image, None);
                }
                Ok(None) => {}
                Err(error) => self.write(vec![("note", json!("no_last_look")), ("error", json!(kind(&error)))]),
            }
        }
        let totals: Map<String, Value> = self.totals.iter()
            .map(|(item, amount)| (item.clone().unwrap_or_else(|| "None".into()), json!(amount))).collect();
        let mut out = Map::new();
        out.insert("totals".into(), Value::Object(totals));
        out.insert("lines".into(), json!(self.lines));
        for (k, v) in &self.status {
            out.insert(k.clone(), v.clone());
        }
        Value::Object(out)
    }
}

/// `RewardLog.tapped`: `frame` with every image it returns offered to `log` first.
pub fn tapped<E>(log: Arc<Mutex<RewardLog>>, mut frame: impl FnMut() -> Result<Option<RgbImage>, E>)
                 -> impl FnMut() -> Result<Option<RgbImage>, E> {
    move || {
        let taken = (log.lock().unwrap().clock)();
        let image = frame()?;
        log.lock().unwrap().offer(image.as_ref(), taken);
        Ok(image)
    }
}
