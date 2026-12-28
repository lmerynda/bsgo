//! The sector's name off the top bar ("HATIR", "276 EXRUN"): white letters at the far left,
//! followed by the red outpost line (`sector.py`).
//!
//! The letters are cut from a near-white, colourless mask (live, a sunlit rock behind the
//! label joined them in a plain brightness mask), and the name ends at the first wide gap.
//! Each glyph is matched against sector-font.json, learnt from labelled samples (`learn`);
//! a letter not learnt yet reads "?", so every sector still has a name of its own.
//!
//! Deviation: `read_sector` takes the font as an `Option<&ScaledFont>` (the shipped one when
//! None); `learn` returns its error as a string.

use crate::combat_log::{Shape, WORD_MATCH, lines, word_shape, words};
use crate::hud_scale::{ScaledFont, despeckle};
use crate::np::{Mask, runs};
use crate::pyjson::{self, round_int};
use image::RgbImage;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-'";

pub fn font_path() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets").join("sector-font.json")
}

static FONT: LazyLock<Option<ScaledFont>> = LazyLock::new(|| {
    let path = font_path();
    path.exists().then(|| ScaledFont::new(Some(&path)).expect("sector-font.json"))
});

/// The label's letter mask and its column runs [(gap before in 4K px, left, right)], up to
/// the wide gap before the red outpost line; nothing joined.
fn letter_runs(image: &RgbImage) -> (Mask, Vec<(Option<f64>, usize, usize)>) {
    let k = image.height() as f64 / 2160.;
    let band = crate::pil::crop(image, 0, round_int(18. * k), round_int(900. * k), round_int(58. * k));
    let (width, height) = (band.width() as usize, band.height() as usize);
    let spread = |p: [u8; 3]| {
        let (lo, hi) = (p[0].min(p[1]).min(p[2]) as f64, p[0].max(p[1]).max(p[2]) as f64);
        (lo, hi - lo, hi)
    };
    // Live 2026-11-24 in 51 Bonamist's red nebula the letters were tinted, (246, 223, 217) to
    // (239, 197, 183) by an orange glow: their spread is under a quarter of their brightness;
    // the nebula's and the red outpost line's is over half.
    let strict: Vec<bool> = band.pixels().map(|p| { let (lo, s, hi) = spread(p.0); lo > 175. && s < 0.25 * hi }).collect();
    // Whole letters from a looser mask, kept only where they hold a strict near-white pixel: at
    // 1080 (2026-11-24, 51 BONAMIST) the letters are 8 px tall, their anti-aliased strokes
    // greyer, and the strict mask alone split them into slivers.
    let loose: Vec<bool> = band.pixels().map(|p| { let (lo, s, hi) = spread(p.0); lo > 120. && s < 0.3 * hi }).collect();
    let components = crate::cv::connected_components(&loose, width, height, 8);
    let mut seeded = vec![false; components.count];
    for (i, &on) in strict.iter().enumerate() {
        if on {
            seeded[components.labels[i] as usize] = true;
        }
    }
    if let Some(first) = seeded.first_mut() {
        *first = false;
    }
    let letters = Mask { width, height, data: components.labels.iter().map(|&l| seeded[l as usize]).collect() };
    let mask = despeckle(&letters, round_int(6. * k * k), 0);
    let mut found = Vec::new();
    let mut last: Option<usize> = None;
    for (left, right) in runs(&mask.any_columns()) {
        let gap = last.map(|last| (left as f64 - last as f64) / k);
        if gap.is_some_and(|g| g > 60.) {
            break; // the red outpost line sits in this gap: the name ended
        }
        found.push((gap, left, right));
        last = Some(right);
    }
    (mask, found)
}

/// The rows a column span holds, cropped to its ink.
fn raster(mask: &Mask, left: usize, right: usize) -> Mask {
    let rows: Vec<usize> = mask.columns(left, right).any_rows().iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
    mask.slice(rows[0], rows[rows.len() - 1] + 1, left, right)
}

/// One empty column apart (4K gap 2 or less): one empty column inside a letter (the 1080 M),
/// or two letters drawn small (HATIR's AT at HUD 0.72 on 1440, live 2026-12-16).
fn close(gap: Option<f64>) -> bool {
    gap.is_some_and(|g| g <= 2.)
}

/// [(gap before, glyph raster)] of the sector label, measured at 4K (k = height / 2160), runs
/// one empty column apart joined into one glyph.
pub fn glyphs(image: &RgbImage) -> Vec<(Option<f64>, Mask)> {
    let (mask, runs) = letter_runs(image);
    let mut spans: Vec<(Option<f64>, usize, usize)> = Vec::new();
    for (gap, left, right) in runs {
        match spans.last_mut() {
            Some(span) if close(gap) => span.2 = right,
            _ => spans.push((gap, left, right)),
        }
    }
    spans.into_iter().map(|(gap, left, right)| (gap, raster(&mask, left, right))).collect()
}

/// [(gap before, glyph raster)] with each close pair joined only where the joined glyph is a
/// learnt letter and its parts are not, else kept apart.
fn letters(image: &RgbImage, font: &ScaledFont) -> Vec<(Option<f64>, Mask)> {
    let (mask, runs) = letter_runs(image);
    let known = |left: usize, right: usize| font.classify(&raster(&mask, left, right), LETTERS, 0.).is_some();
    let mut spans: Vec<(Option<f64>, usize, usize)> = Vec::new();
    for (gap, left, right) in runs {
        if let Some(span) = spans.last_mut()
            && close(gap)
            && known(span.1, right)
            && !(known(span.1, span.2) && known(left, right)) {
            span.2 = right;
            continue;
        }
        spans.push((gap, left, right));
    }
    spans.into_iter().map(|(gap, left, right)| (gap, raster(&mask, left, right))).collect()
}

/// The sector's name, "?" for letters not learnt yet; None when no label shows.
pub fn read_sector(image: &RgbImage, font: Option<&ScaledFont>) -> Option<String> {
    let font = font.or(FONT.as_ref())?;
    let found = letters(image, font);
    if found.is_empty() {
        return None;
    }
    let mut text = String::new();
    for (gap, raster) in &found {
        if gap.is_some_and(|g| g > 9.) {
            text.push(' ');
        }
        text.push(font.classify(raster, LETTERS, 0.).unwrap_or('?'));
    }
    Some(text)
}

/// The red outpost line's colour, the same over the dark, the nebula and the sun (live 2026-12-23).
const OUTPOST_RED: [u8; 3] = [201, 46, 71];

/// Where the red outpost line starts, in 4K px: the sector's name ends just before it, so it moves
/// when the sector changes, also where the white name itself cannot be read. None without the line.
pub fn outpost_start(image: &RgbImage) -> Option<f64> {
    let k = image.height() as f64 / 2160.;
    let band = crate::pil::crop(image, 0, round_int(18. * k), round_int(900. * k), round_int(58. * k));
    let (width, height) = (band.width() as usize, band.height() as usize);
    let data = band.pixels().map(|p| p.0.iter().zip(OUTPOST_RED).all(|(&v, red)| v.abs_diff(red) <= 16)).collect();
    let mask = Mask { width, height, data };
    // Columns holding a letter's upright stroke.
    let strokes: Vec<usize> = (0..width).filter(|&x| (0..height).filter(|&y| mask.get(y, x)).count() as f64 >= 7. * k).collect();
    // A line of text has many of them; a patch of nebula in this colour does not.
    if (strokes.len() as f64) < 40. * k {
        return None;
    }
    strokes.first().map(|&x| x as f64 / k)
}

/// The red outpost line's second word at the size words are compared at: "OUTPOST PROGRESS: 100.0%"
/// (under construction or standing), "OUTPOST REPAIRING: 59:32" (destroyed), "OUTPOST N/A" (home).
pub fn outpost_word(image: &RgbImage) -> Option<Shape> {
    let k = image.height() as f64 / 2160.;
    let band = crate::pil::crop(image, 0, round_int(18. * k), round_int(900. * k), round_int(58. * k));
    let (width, height) = (band.width() as usize, band.height() as usize);
    let data = band.pixels().map(|p| p.0.iter().zip(OUTPOST_RED).all(|(&v, red)| v.abs_diff(red) <= 40)).collect();
    let mask = Mask { width, height, data };
    let start = (outpost_start(image)? * k) as usize;
    let mask = mask.columns(start.saturating_sub(round_int(4. * k) as usize), width);
    let (top, bottom) = *lines(&mask, round_int(12. * k) as usize).iter().max_by_key(|(top, bottom)| mask.rows(*top, *bottom).count())?;
    let words = words(&mask, top, bottom);
    let word = words.get(1)?;
    word_shape(&mask.slice(top, bottom, word[0].0, word[word.len() - 1].1))
}

pub fn repairing_path() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets").join("data").join("outpost-repairing.png")
}

static REPAIRING: LazyLock<Shape> = LazyLock::new(|| Shape::load(&repairing_path()));

/// How far the outpost line's second word is from "REPAIRING:"; None without the line.
pub fn from_repairing(image: &RgbImage) -> Option<f64> {
    Some(REPAIRING.difference(&outpost_word(image)?))
}

/// Whether the sector's outpost is destroyed. The user, 2026-12-28: "if they destroyed the outpost
/// we should quickly jump away. we usually mine near the outpost".
pub fn outpost_destroyed(image: &RgbImage) -> bool {
    from_repairing(image).is_some_and(|far| far <= WORD_MATCH)
}

/// Add [(image, its sector name)] samples to the font: one more raster per letter seen.
pub fn learn(samples: &[(RgbImage, String)], path: &Path) -> Result<(), String> {
    let mut data: Value = if path.exists() {
        serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
    } else {
        json!({"name": "sector-label", "scale": pyjson::float(1.), "glyphs": {}})
    };
    for (image, name) in samples {
        let letters: Vec<char> = name.chars().filter(|&c| c != ' ').collect();
        // Close runs joined, or apart when that gives one glyph per letter (HATIR's AT drawn small).
        let joined = glyphs(image);
        let found = if joined.len() == letters.len() { joined } else {
            let (mask, runs) = letter_runs(image);
            runs.into_iter().map(|(gap, left, right)| (gap, raster(&mask, left, right))).collect()
        };
        if found.len() != letters.len() {
            return Err(format!("ValueError: {}: {} glyphs for {} letters", pyjson::str_repr(name), found.len(), letters.len()));
        }
        for (char, (_, raster)) in letters.iter().zip(&found) {
            let rows: Vec<Value> = (0..raster.height)
                .map(|y| json!((0..raster.width).map(|x| if raster.get(y, x) { '1' } else { '0' }).collect::<String>()))
                .collect();
            let glyphs = data["glyphs"].as_object_mut().ok_or("glyphs must be a mapping")?;
            glyphs.entry(char.to_string()).or_insert_with(|| json!([])).as_array_mut().ok_or("variants must be a list")?.push(json!(rows));
        }
    }
    let text = pyjson::dumps(&data, pyjson::Options { ensure_ascii: true, allow_nan: true, indent: Some(0) }).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// The bands of the banner a jump lands with, "PERFORM ANY ACTION TO ENTER THE SECTOR" and its big
/// white countdown below: 4K px from the top middle (left, top, right, bottom), and the share of
/// near-white pixels each holds at least. Live 2026-12-24: 24% and 16% on three landings (Tartalon,
/// Gemino twice); at most 3% on twenty frames without it (flight in Gemino, Spectris and Tartalon,
/// docked, the Pilot Log open).
const BANNER: [((f64, f64, f64, f64), f64); 2] = [((-190., 570., 190., 665.), 0.12), ((-610., 430., 610., 530.), 0.08)];

/// Whether the jump's landing banner shows: the ship is in the sector it jumped to.
pub fn entering_banner(image: &RgbImage) -> bool {
    let k = image.height() as f64 / 2160.;
    let cx = image.width() as f64 / 2.;
    BANNER.iter().all(|&((x0, y0, x1, y1), least)| {
        let (left, top) = ((cx + x0 * k).max(0.) as u32, (y0 * k) as u32);
        let (right, bottom) = (((cx + x1 * k) as u32).min(image.width()), ((y1 * k) as u32).min(image.height()));
        let (mut white, mut all) = (0usize, 0usize);
        for y in top..bottom {
            for x in left..right {
                let p = image.get_pixel(x, y);
                all += 1;
                white += usize::from(p[0].min(p[1]).min(p[2]) > 200);
            }
        }
        all > 0 && white as f64 / all as f64 > least
    })
}
