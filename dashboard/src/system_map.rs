//! The sector map (M): the ship's own coordinates in its bottom bar, "85.8, 56.1, 0.0".
//!
//! x is to the right on the map, y up, the third number the height. The bar sits at the bottom
//! centre and grows with the HUD, so nothing here is a pixel position: every row of bright glyphs
//! in the bottom middle is read, and only one that spells three numbers counts. No such row means
//! the map is not open. The digits are matched against the game's own font (system-map/digits.png,
//! ten 60 x 100 cells).

use crate::pil::{self, Filter, Plane};
use image::RgbImage;
use std::sync::OnceLock;

pub type Position = [f64; 3];

/// Glyph pixels: near white in every channel (the box is ~16, the nebula beside it is coloured).
/// Thin strokes are dimmer the smaller the HUD, so the lower levels are tried next.
const BRIGHT: [u8; 3] = [95, 70, 50];
/// A digit is normalised to this height, its aspect kept, centred in a cell this wide.
const CELL: (usize, usize) = (28, 32);
/// The best digit's correlation, and its lead over the second best.
const SCORE: f64 = 0.65;
const LEAD: f64 = 0.02;
/// Or a lower score far ahead of the rest: a "1" is four pixels wide at HUD 0.72.
const THIN: (f64, f64) = (0.5, 0.2);

/// A bounding box: left, top, right, bottom (exclusive).
type Area = (usize, usize, usize, usize);

fn whiteness(image: &RgbImage) -> Plane {
    Plane { width: image.width() as usize, height: image.height() as usize,
            data: image.pixels().map(|p| p.0[0].min(p.0[1]).min(p.0[2])).collect() }
}

fn normalised(plane: &Plane, area: Area) -> Vec<f64> {
    let (left, top, right, bottom) = area;
    let (width, height) = (right - left, bottom - top);
    let wide = ((width * CELL.1) as f64 / height as f64).round().clamp(1.0, CELL.0 as f64) as usize;
    let glyph = pil::resize_box(plane, wide, CELL.1, Filter::Bilinear, (left as f64, top as f64, right as f64, bottom as f64));
    let mut cell = vec![0.0; CELL.0 * CELL.1];
    let shift = (CELL.0 - wide) / 2;
    for y in 0..CELL.1 {
        for x in 0..wide {
            cell[y * CELL.0 + x + shift] = glyph.get(x, y) as f64;
        }
    }
    let mean = cell.iter().sum::<f64>() / cell.len() as f64;
    let norm = cell.iter().map(|v| (v - mean).powi(2)).sum::<f64>().sqrt().max(1e-9);
    cell.iter().map(|v| (v - mean) / norm).collect()
}

/// The box of the bright pixels inside `area`, or None.
fn tight(plane: &Plane, area: Area, bright: u8) -> Option<Area> {
    let mut out: Option<Area> = None;
    for y in area.1..area.3 {
        for x in area.0..area.2 {
            if plane.get(x, y) >= bright {
                let b = out.unwrap_or((x, y, x + 1, y + 1));
                out = Some((b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1)));
            }
        }
    }
    out
}

fn templates() -> &'static [Vec<f64>] {
    static DIGITS: OnceLock<Vec<Vec<f64>>> = OnceLock::new();
    DIGITS.get_or_init(|| {
        let sheet = image::load_from_memory(include_bytes!("../assets/data/system-map/digits.png")).expect("digits.png").to_rgb8();
        let plane = whiteness(&sheet);
        (0..10).map(|d| normalised(&plane, tight(&plane, (d * 60, 0, d * 60 + 60, 100), BRIGHT[0]).expect("a digit per cell"))).collect()
    })
}

fn digit(plane: &Plane, area: Area) -> Option<char> {
    let glyph = normalised(plane, area);
    let mut scores: Vec<(f64, usize)> = templates().iter().enumerate()
        .map(|(d, t)| (t.iter().zip(&glyph).map(|(a, b)| a * b).sum(), d)).collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, lead) = (scores[0].0, scores[0].0 - scores[1].0);
    (best >= SCORE && lead >= LEAD || best >= THIN.0 && lead >= THIN.1).then(|| char::from(b'0' + scores[0].1 as u8))
}

/// "x, y, z", each with exactly one decimal as the map writes them. The bar's box is narrower than
/// its longest text and cuts the end off: live 2026-12-28 in Exrun it showed "105.6, -124.8, -0.",
/// so the height alone may end in its point (less than one unit off).
fn parse(text: &str) -> Option<Position> {
    let text = if text.ends_with('.') { format!("{text}0") } else { text.to_string() };
    let numbers: Vec<f64> = text.split(',').map(|part| {
        let (whole, tenth) = part.strip_prefix('-').unwrap_or(part).split_once('.')?;
        let digits = |t: &str, most: usize| (1..=most).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
        if digits(whole, 3) && digits(tenth, 1) { part.parse().ok() } else { None }
    }).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// The text of the row of glyphs between `top` and `bottom` (the digits' own height).
fn line(plane: &Plane, (left, top, right, bottom): Area, bright: u8) -> Option<Position> {
    let height = bottom - top;
    let below = (bottom + height / 3).min(plane.height); // a comma hangs under the line
    let lit = |x: usize| (top..below).any(|y| plane.get(x, y) >= bright);
    let mut text = String::new();
    let mut x = left;
    while x < right {
        if !lit(x) {
            x += 1;
            continue;
        }
        let start = x;
        while x < right && lit(x) {
            x += 1;
        }
        let glyph = tight(plane, (start, top, x, below), bright)?;
        let tall = glyph.3 - glyph.1;
        if tall as f64 >= 0.8 * height as f64 && glyph.2 - glyph.0 > tall * 9 / 10 {
            // Two digits that touch ("94" at HUD 0.72): apart at the column with the least ink.
            let third = (glyph.2 - glyph.0) / 3;
            let ink = |x: usize| (glyph.1..glyph.3).map(|y| plane.get(x, y) as u32).sum::<u32>();
            let cut = (glyph.0 + third..glyph.2 - third).min_by_key(|&x| ink(x))?;
            for half in [(glyph.0, glyph.1, cut, glyph.3), (cut, glyph.1, glyph.2, glyph.3)] {
                text.push(digit(plane, tight(plane, half, bright)?)?);
            }
            continue;
        }
        text.push(if tall as f64 >= 0.8 * height as f64 {
            digit(plane, glyph)?
        } else if glyph.1 as f64 > top as f64 + 0.7 * height as f64 {
            if glyph.3 as f64 > bottom as f64 + 0.06 * height as f64 { ',' } else { '.' }
        } else if tall as f64 <= 0.3 * height as f64 {
            '-'
        } else {
            return None;
        });
    }
    parse(&text)
}

/// The ship's coordinates off the open sector map, or None (no map, or not readable).
pub fn coordinates(image: &RgbImage) -> Option<Position> {
    let (width, height) = (image.width() as i64, image.height() as i64);
    // The bar's text box, at the largest HUD: the middle of the bottom of the screen.
    let part = pil::crop(image, width * 38 / 100, height * 84 / 100, width * 62 / 100, height);
    let plane = whiteness(&part);
    BRIGHT.iter().find_map(|&bright| read(&plane, bright))
}

fn read(plane: &Plane, bright: u8) -> Option<Position> {
    let mask: Vec<bool> = plane.data.iter().map(|&v| v >= bright).collect();
    let found = crate::cv::connected_components(&mask, plane.width, plane.height, 8);
    let glyphs: Vec<Area> = found.stats.iter().skip(1).map(|s| {
        let (x, y, w, h) = (s.left as usize, s.top as usize, s.width as usize, s.height as usize);
        (x, y, x + w, y + h)
    }).filter(|g| (8..=60).contains(&(g.3 - g.1)) && g.2 - g.0 <= 2 * (g.3 - g.1)).collect();
    // Every digit's own row is tried: the ones of a text line are equally tall and level.
    let mut tried: Vec<(usize, usize)> = Vec::new();
    for glyph in &glyphs {
        let tall = glyph.3 - glyph.1;
        let slack = (tall / 10).max(1);
        if tried.iter().any(|(top, bottom)| top.abs_diff(glyph.1) <= slack && bottom.abs_diff(glyph.3) <= slack) {
            continue;
        }
        tried.push((glyph.1, glyph.3));
        let mut row: Vec<&Area> = glyphs.iter().filter(|g| g.1.abs_diff(glyph.1) <= slack && g.3.abs_diff(glyph.3) <= slack).collect();
        if row.len() < 6 {
            continue; // three numbers have at least six digits
        }
        row.sort();
        // A run of digits with no gap wider than a comma, a space, a minus sign and a "1"'s own margin.
        for run in row.chunk_by(|a, b| b.0 as f64 - a.2 as f64 <= 2.2 * tall as f64).filter(|run| run.len() >= 6) {
            let (top, bottom) = (run.iter().map(|g| g.1).min()?, run.iter().map(|g| g.3).max()?);
            let left = run[0].0.saturating_sub(tall * 3 / 4); // a minus sign before the first digit
            let end = run[run.len() - 1].2;
            // A cut-off height ends in its point, which is no digit of the run.
            for right in [end, (end + tall / 2).min(plane.width)] {
                if let Some(position) = line(plane, (left, top, right, bottom), bright) {
                    return Some(position);
                }
            }
        }
    }
    None
}

/// Whether the sector map is open: its bar spells the ship's coordinates.
pub fn shown(image: &RgbImage) -> bool {
    coordinates(image).is_some()
}
