//! The ammo count on a weapon slot's plate: the white digits under its hexagon (`ammo_plates.py`).
//!
//! Placed by the measured HUD scale from the client's bottom-right corner (weapon_slots
//! PLATES), in a box around the plate centre. Blobs touching the box's bottom or sides
//! (a firing slot's outline ring) are dropped. Glyphs are white (every channel above 170)
//! and compared with references cut from real frames (ammo-plate-digits.json) on a shared
//! grid. All rocket slots share one pool.
//!
//! The reference bank is compiled in from `dashboard/assets/ammo-plate-digits.json`.

use crate::cv::np_mean;
use crate::exception::Exception;
use crate::pil::{self, Filter, Plane};
use crate::weapon_slots::plate;
use image::RgbImage;
use serde_json::Value;
use std::sync::OnceLock;

/// Native px around the plate centre: left, top, right, bottom.
pub const BOX: [f64; 4] = [-22.0, -11.0, 24.0, 13.0];
pub const WHITE: u8 = 170;
pub const GRID: (usize, usize) = (6, 9);
const BANK: &str = include_str!("../assets/ammo-plate-digits.json");

/// A boolean mask, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub data: Vec<bool>,
}

impl Mask {
    fn at(&self, x: usize, y: usize) -> bool {
        self.data[y * self.width + x]
    }

    fn crop(&self, left: usize, top: usize, right: usize, bottom: usize) -> Mask {
        let mut data = Vec::with_capacity((right - left) * (bottom - top));
        for y in top..bottom {
            for x in left..right {
                data.push(self.at(x, y));
            }
        }
        Mask { width: right - left, height: bottom - top, data }
    }
}

/// The mask resized to the shared grid with PIL BILINEAR, as 0..1 floats.
fn grid(mask: &Mask) -> Vec<f64> {
    let plane = Plane::from_mask(mask.width, mask.height, &mask.data);
    pil::resize(&plane, GRID.0, GRID.1, Filter::Bilinear).data.iter().map(|&v| v as f64 / 255.0).collect()
}

/// (digit, grid, width/height) for every reference glyph, in the bank's order.
fn references() -> &'static [(String, Vec<f64>, f64)] {
    static BANK_CACHE: OnceLock<Vec<(String, Vec<f64>, f64)>> = OnceLock::new();
    BANK_CACHE.get_or_init(|| {
        let data: Value = serde_json::from_str(BANK).expect("ammo-plate-digits.json");
        let mut out = Vec::new();
        for (digit, variants) in data["digits"].as_object().unwrap() {
            for rows in variants.as_array().unwrap() {
                let rows: Vec<&str> = rows.as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
                let width = rows[0].chars().count();
                let mask = Mask { width, height: rows.len(), data: rows.iter().flat_map(|r| r.chars().map(|c| c == '1')).collect() };
                out.push((digit.clone(), grid(&mask), width as f64 / rows.len() as f64));
            }
        }
        out
    })
}

/// `mask` less every 8-connected blob touching its bottom or sides.
fn without_edge_blobs(mask: &Mask) -> Mask {
    let (width, height) = (mask.width, mask.height);
    let mut seen = vec![false; mask.data.len()];
    let mut keep = mask.clone();
    for y0 in 0..height {
        for x0 in 0..width {
            if !mask.at(x0, y0) || seen[y0 * width + x0] {
                continue;
            }
            let (mut stack, mut blob, mut edge) = (vec![(y0, x0)], Vec::new(), false);
            seen[y0 * width + x0] = true;
            while let Some((y, x)) = stack.pop() {
                blob.push((y, x));
                edge = edge || y == 0 || y == height - 1 || x == 0 || x == width - 1;
                for ny in y as i64 - 1..=y as i64 + 1 {
                    for nx in x as i64 - 1..=x as i64 + 1 {
                        if ny >= 0 && (ny as usize) < height && nx >= 0 && (nx as usize) < width {
                            let (ny, nx) = (ny as usize, nx as usize);
                            if mask.at(nx, ny) && !seen[ny * width + nx] {
                                seen[ny * width + nx] = true;
                                stack.push((ny, nx));
                            }
                        }
                    }
                }
            }
            if edge {
                for (y, x) in blob {
                    keep.data[y * width + x] = false;
                }
            }
        }
    }
    keep
}

/// `image.crop(box)`: pixels outside the image are black.
pub fn crop_rgb(image: &RgbImage, left: i64, top: i64, right: i64, bottom: i64) -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(((right - left).max(0) * (bottom - top).max(0)) as usize);
    for y in top..bottom {
        for x in left..right {
            out.push(if x >= 0 && y >= 0 && x < image.width() as i64 && y < image.height() as i64 {
                image.get_pixel(x as u32, y as u32).0
            } else {
                [0, 0, 0]
            });
        }
    }
    out
}

/// The count on `slot`'s plate, or None when it does not read cleanly.
pub fn read_ammo(image: &RgbImage, scale: f64, slot: u8) -> Option<i64> {
    read_plate(image, scale, slot).0.ok()
}

/// The count or why there is none, and the white pixels it was read from.
fn read_plate(image: &RgbImage, scale: f64, slot: u8) -> (Result<i64, String>, Mask) {
    let (width, height) = (image.width() as f64, image.height() as f64);
    let (dx, dy) = plate(slot);
    let (cx, cy) = (width - dx * scale, height - dy * scale);
    let b: Vec<i64> = [cx, cy, cx, cy].iter().zip(BOX).map(|(c, d)| crate::pyjson::round_int(c + d * scale)).collect();
    let (w, h) = ((b[2] - b[0]).max(0) as usize, (b[3] - b[1]).max(0) as usize);
    let pixels = crop_rgb(image, b[0], b[1], b[2], b[3]);
    let raw = Mask { width: w, height: h, data: pixels.iter().map(|p| p[0].min(p[1]).min(p[2]) > WHITE).collect() };
    let mask = without_edge_blobs(&raw);
    // Column runs of the columns holding any pixel.
    let columns: Vec<bool> = (0..w).map(|x| (0..h).any(|y| mask.at(x, y))).collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut x = 0;
    while x < w {
        if columns[x] {
            let start = x;
            while x < w && columns[x] {
                x += 1;
            }
            runs.push((start, x));
        } else {
            x += 1;
        }
    }
    if !(1..=5).contains(&runs.len()) {
        return (Err(format!("{} glyphs", runs.len())), mask);
    }
    let (mut text, mut heights) = (String::new(), Vec::new());
    for (left, right) in runs {
        let rows: Vec<usize> = (0..h).filter(|&y| (left..right).any(|x| mask.at(x, y))).collect();
        let glyph = mask.crop(left, rows[0], right, rows[rows.len() - 1] + 1);
        heights.push(glyph.height);
        let aspect = glyph.width as f64 / glyph.height as f64;
        if aspect < 0.35 {
            text.push('1');
            continue;
        }
        let shape = grid(&glyph);
        let mut scores: Vec<(f64, &str)> = references().iter().filter(|(digit, _, _)| digit != "1")
            .map(|(digit, reference, _)| {
                let diffs: Vec<f64> = shape.iter().zip(reference).map(|(a, b)| (a - b).abs()).collect();
                (np_mean(&diffs), digit.as_str())
            }).collect();
        scores.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(b.1)));
        // The runner-up is the best other digit: a digit's own variants do not compete.
        let runner_up = scores.iter().find(|(_, digit)| *digit != scores[0].1).map_or(1.0, |s| s.0);
        if scores[0].0 > 0.18 || runner_up - scores[0].0 < 0.04 {
            return (Err(format!("after {text:?}: {} at {:.3}, next digit at {runner_up:.3}", scores[0].1, scores[0].0)), mask);
        }
        text.push_str(scores[0].1);
    }
    let (max, min) = (*heights.iter().max().unwrap(), *heights.iter().min().unwrap());
    if max - min > 1 || (max as f64) < 6.0 * scale || (text.starts_with('0') && text.len() > 1) {
        return (Err(format!("{text:?} with glyph heights {heights:?}")), mask);
    }
    (text.parse().map_err(|_| text), mask)
}

/// The shared rocket pool: the reading most rocket plates agree on, or None.
pub fn rocket_ammo(image: &RgbImage, scale: f64, rocket_slots: &[u8]) -> Option<i64> {
    let readings: Vec<i64> = rocket_slots.iter().filter_map(|&slot| read_ammo(image, scale, slot)).collect();
    let count = |v: i64| readings.iter().filter(|&&r| r == v).count();
    let best = *readings.iter().max_by_key(|&&r| count(r))?;
    if count(best) * 2 > readings.len() || readings.len() == 1 { Some(best) } else { None }
}

/// `ammo-plates <picture>...`: the count read on every weapon slot of saved pictures; an unread one
/// with its white pixels.
pub fn main(argv: &[String]) -> Result<String, Exception> {
    let mut rows = Vec::new();
    for path in argv {
        let image = image::open(path).map_err(|e| Exception::new("ValueError", &format!("{path}: {e}")))?.to_rgb8();
        let scale = crate::hud_scale::detect_scale(&image).0.unwrap_or(image.height() as f64 / 1665.0);
        rows.push(format!("{path} (HUD {scale:.4})"));
        for (slot, _) in crate::weapon_slots::PLATES {
            match read_plate(&image, scale, slot) {
                (Ok(count), _) => rows.push(format!("  {slot}: {count}")),
                (Err(why), mask) => {
                    rows.push(format!("  {slot}: not read, {why}"));
                    rows.extend(mask.data.chunks(mask.width).map(|row| row.iter().map(|&on| if on { '#' } else { '.' }).collect()));
                }
            }
        }
    }
    Ok(rows.join("\n"))
}
