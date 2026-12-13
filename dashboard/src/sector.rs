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

use crate::hud_scale::{ScaledFont, despeckle};
use crate::np::{Mask, runs};
use crate::pyjson::{self, round_int};
use image::RgbImage;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-'";

pub fn font_path() -> PathBuf {
    crate::fixtures::repo_root().join("tools").join("offline-bot").join("bsgo_offline").join("sector-font.json")
}

static FONT: LazyLock<Option<ScaledFont>> = LazyLock::new(|| {
    let path = font_path();
    path.exists().then(|| ScaledFont::new(Some(&path)).expect("sector-font.json"))
});

/// [(gap before, glyph raster)] of the sector label, measured at 4K (k = height / 2160).
pub fn glyphs(image: &RgbImage) -> Vec<(Option<f64>, Mask)> {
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
    let mut found: Vec<(Option<f64>, Mask)> = Vec::new();
    let (mut last, mut start): (Option<usize>, usize) = (None, 0);
    for (left, right) in runs(&mask.any_columns()) {
        let mut left = left;
        let mut gap = last.map(|last| (left as f64 - last as f64) / k);
        if gap.is_some_and(|g| g > 60.) {
            break; // the red outpost line sits in this gap: the name ended
        }
        if gap.is_some_and(|g| g <= 2.) {
            // One empty column inside a letter (the 1080 M): letters stand 4 or more apart.
            gap = found.pop().unwrap().0;
            left = start;
        }
        let rows: Vec<usize> = mask.columns(left, right).any_rows().iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
        found.push((gap, mask.slice(rows[0], rows[rows.len() - 1] + 1, left, right)));
        last = Some(right);
        start = left;
    }
    found
}

/// The sector's name, "?" for letters not learnt yet; None when no label shows.
pub fn read_sector(image: &RgbImage, font: Option<&ScaledFont>) -> Option<String> {
    let font = font.or(FONT.as_ref());
    let found = glyphs(image);
    let font = font.filter(|_| !found.is_empty())?;
    let mut text = String::new();
    for (gap, raster) in &found {
        if gap.is_some_and(|g| g > 9.) {
            text.push(' ');
        }
        text.push(font.classify(raster, LETTERS, 0.).unwrap_or('?'));
    }
    Some(text)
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
        let found = glyphs(image);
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
