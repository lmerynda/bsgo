//! Bounded brown-rock candidates in the native flight view, verified by HUD later (`visible_scan_vision.py`).
//!
//! Candidates are click proposals, not asteroid identities or unscanned claims.
//! Exclude native HUD, chat, sidebar, own ship and large gray planetoids. Never
//! authorize Z until a later selected-asteroid HUD and world marker agree.
//!
//! Larger 16:9 frames (full-screen 4K) are resampled to 2560 x 1440 first: the 3D
//! view scales with the resolution, so rocks keep their native sizes, while the HUD
//! is drawn smaller than native there and stays inside the native exclusions.
//!
//! Deviations: rows are structs with a `plain()` in Python's key order; `dense_heading`'s
//! `choose` returns an index into the distinct clusters it is shown.

use crate::np::Mask;
use crate::pil::{self, Filter, Plane};
use crate::pyjson::round_int;
use image::RgbImage;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A click proposal: (x, y) and box in image pixels, area in native px.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub x: i64,
    pub y: i64,
    pub box_: [i64; 4],
    pub signature: String,
    pub area: i64,
}

impl Candidate {
    pub fn plain(&self) -> Value {
        json!({"x": self.x, "y": self.y, "box": self.box_, "signature": self.signature, "area": self.area})
    }
}

/// 8-connected blobs as [left, top, right, bottom, pixels], in order of their first
/// pixel (top row first).
pub fn components(mask: &Mask) -> Vec<[i64; 5]> {
    let found = crate::cv::connected_components(&mask.data, mask.width, mask.height, 8);
    let mut seen = vec![false; found.count];
    let mut out = Vec::new();
    for &label in &found.labels {
        if label > 0 && !seen[label as usize] {
            seen[label as usize] = true;
            let s = found.stats[label as usize];
            out.push([s.left as i64, s.top as i64, (s.left + s.width) as i64, (s.top + s.height) as i64, s.area as i64]);
        }
    }
    out
}

/// (2560 x 1440 view, factor back to image pixels), or None.
pub fn native_view(image: &RgbImage) -> Option<(RgbImage, f64)> {
    if image.dimensions() == (2560, 1440) {
        return Some((image.clone(), 1.0));
    }
    if image.width() < 2560 || image.width() as u64 * 9 != image.height() as u64 * 16 {
        return None;
    }
    Some((pil::resize_rgb(image, 2560, 1440, Filter::Bilinear), image.width() as f64 / 2560.0))
}

/// `values[y0:y1, x0:x1]` of a row-major plane as numpy slices it.
fn window<T: Copy>(values: &[T], width: usize, height: usize, x0: i64, y0: i64, x1: i64, y1: i64) -> Vec<T> {
    let (x1, y1) = (x1.clamp(0, width as i64) as usize, y1.clamp(0, height as i64) as usize);
    let (x0, y0) = ((x0.max(0) as usize).min(x1), (y0.max(0) as usize).min(y1));
    (y0..y1).flat_map(|y| values[y * width + x0..y * width + x1].iter().copied()).collect()
}

fn rgb_at(rgb: &RgbImage, x: usize, y: usize) -> [i16; 3] {
    rgb.get_pixel(x as u32, y as u32).0.map(i16::from)
}

/// Small, bright and brighter than around it in the native view: lit debris no click
/// selects. A small rock before a bright planet is bright too, but not brighter than the
/// planet around it.
fn lit_speck(view: &RgbImage, row: &Candidate) -> bool {
    let pad = 8;
    let [left, top, right, bottom] = row.box_;
    if bottom - top >= 24 {
        return false;
    }
    let luma = pil::convert_l(&pil::crop(view, left - pad, top - pad, right + pad, bottom + pad));
    let (w, h) = (luma.width, luma.height);
    let pad = pad as usize;
    if w <= 2 * pad || h <= 2 * pad {
        return false;
    }
    let total: f32 = luma.data.iter().map(|&v| v as f32).sum();
    let inner: Vec<u8> = window(&luma.data, w, h, pad as i64, pad as i64, (w - pad) as i64, (h - pad) as i64);
    let inner_sum: f32 = inner.iter().map(|&v| v as f32).sum();
    let ring = (total - inner_sum) / (luma.data.len() - inner.len()).max(1) as f32;
    let mean = (inner_sum as f64 / inner.len() as f64) as f32 as f64;
    mean > 25.0 && mean > (ring + 10.0) as f64
}

pub fn visible_rock_candidates(image: &RgbImage) -> Vec<Candidate> {
    let Some((view, factor)) = native_view(image) else { return Vec::new() };
    let mut rows: Vec<Candidate> = native_candidates(&view).into_iter().filter(|row| !lit_speck(&view, row)).collect();
    if factor != 1.0 {
        for row in &mut rows {
            row.x = round_int(row.x as f64 * factor);
            row.y = round_int(row.y as f64 * factor);
            row.box_ = row.box_.map(|v| round_int(v as f64 * factor));
        }
    }
    let marked = marker_text(image);
    let unit = image.width() as f64 / 2560.0;
    rows.into_iter().filter(|row| !star(image, row) && !near_marker(&marked, row, unit)).collect()
}

/// Pixels of the game's coloured marker text: red (friendly), blue and yellow (hostile),
/// where under half of the 49 px around share the colour and the pixel is 100+ brighter than
/// that average. Live 2026-12-13 in Spectris the new red nebula passed the colour test
/// everywhere and every rock before it counted as a ship's label; text is thin bright
/// strokes on its own, a sky is coloured all over and its patch edges are dimmer.
fn marker_text(rgb: &RgbImage) -> Mask {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let coloured: Vec<bool> = rgb.pixels().map(|p| {
        let [r, g, b] = p.0.map(i16::from);
        (r > 170 && g < 110 && b < 110) || (b > 170 && r < 140 && b > r + 50)
            || (r > 140 && g > 110 && b < 80 && g as f64 > 0.68 * r as f64)
    }).collect();
    let radius = 24.0 * w as f64 / 2560.0;
    let share = pil::box_blur(&pil::Plane::from_mask(w, h, &coloured), radius);
    let value = pil::Plane { width: w, height: h, data: rgb.pixels().map(|p| p.0[0].max(p.0[1]).max(p.0[2])).collect() };
    let around = pil::box_blur(&value, radius);
    Mask { width: w, height: h, data: (0..w * h).map(|i| coloured[i] && share.data[i] < 128
        && value.data[i] as i16 - around.data[i] as i16 >= MARKER_STANDS_OUT).collect() }
}

const MARKER_STANDS_OUT: i16 = 100;

/// A proposal by a ship's marker label: ships carry markers, unselected rocks do not.
fn near_marker(marked: &Mask, row: &Candidate, unit: f64) -> bool {
    let (x, y, reach) = (row.x, row.y, round_int(107.0 * unit));
    let inside = window(&marked.data, marked.width, marked.height, x - reach, y - reach.div_euclid(2), x + reach, y + reach);
    inside.iter().filter(|&&v| v).count() as f64 > 40.0 * unit * unit
}

/// A small, bright, blue-white glow: a star, not a rock.
fn star(rgb: &RgbImage, row: &Candidate) -> bool {
    let [x0, y0, x1, y1] = row.box_;
    let (w, h) = (rgb.width() as i64, rgb.height() as i64);
    let (x1, y1) = (x1.clamp(0, w), y1.clamp(0, h));
    let (x0, y0) = (x0.clamp(0, x1), y0.clamp(0, y1));
    let n = ((x1 - x0) * (y1 - y0)) as f64;
    if n == 0.0 || row.area >= 600 { // native px: rocks this big are never stars
        return false;
    }
    let (mut brightest, mut red, mut blue) = (0i16, 0i64, 0i64);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = rgb_at(rgb, x as usize, y as usize);
            brightest = brightest.max(p[0]).max(p[1]).max(p[2]);
            red += p[0] as i64;
            blue += p[2] as i64;
        }
    }
    brightest >= 230 && blue as f64 / n - red as f64 / n > 10.0
}

fn native_candidates(image: &RgbImage) -> Vec<Candidate> {
    // The two searches run side by side, as in Python.
    let (contrast, brown) = std::thread::scope(|scope| {
        let contrast = scope.spawn(|| contrast_candidates(image, 12, 24.0));
        let brown = brown_candidates(image);
        (contrast.join().expect("contrast search"), brown)
    });
    // Grey rocks (Vidofnir) fail the brown mask: add contrast proposals that are
    // not already covered by a brown one.
    let covered = |row: &Candidate| brown.iter().any(|other| {
        let b = other.box_;
        b[0] - 10 <= row.x && row.x <= b[2] + 10 && b[1] - 10 <= row.y && row.y <= b[3] + 10
    });
    let extra: Vec<Candidate> = contrast.into_iter().filter(|row| !covered(row)).collect();
    let mut rows = brown;
    rows.extend(extra);
    rows.sort_by_key(|row| -row.area);
    rows.truncate(64);
    rows
}

/// 5x5 closing (dilate, then erode) as box-blur thresholds: the same pixels as
/// MaxFilter(5) then MinFilter(5).
fn close(mask: &Mask) -> Mask {
    let grown = pil::box_blur(&pil::plane_from_mask(mask), 2.0);
    let grown = Plane::from_mask(mask.width, mask.height, &grown.data.iter().map(|&v| v > 5).collect::<Vec<_>>());
    let closed = pil::box_blur(&grown, 2.0);
    Mask { width: mask.width, height: mask.height, data: closed.data.iter().map(|&v| v >= 250).collect() }
}

/// Clear the HUD in the native view: top bar and cards, chat, radar block,
/// bottom bar, the right column (quests, weapons) and the own ship.
fn hud_free(mask: &mut Mask) {
    let (h, w) = (mask.height, mask.width);
    mask.fill(0, 200, 0, w, false);
    mask.fill(1360, h, 0, w, false);
    mask.fill(800, h, 0, 690, false);
    mask.fill(1020, h, 1000, 1560, false);
    mask.fill(0, h, 2010, w, false);
    // The own ship (the Hel, 2026-12-24 at 4K: about 75 x 40 native px at 1280, 767). A 380 x 300 box
    // here hid the nearest rocks, the second largest proposal of a Hatir view among them.
    mask.fill(700, 840, 1180, 1380, false);
}

/// numpy's linear percentile of a float32 array: index and weight in float64, the
/// interpolation in float32.
fn percentile_f32(values: &[f32], q: f64) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    let position = (n - 1) as f64 * (q / 100.0);
    let low = position.floor() as usize;
    let high = (low + 1).min(n - 1);
    let t = position - low as f64;
    let (a, b) = (sorted[low], sorted[high]);
    let diff = b - a;
    if t >= 0.5 { b - diff * (1.0 - t) as f32 } else { a + diff * t as f32 }
}

fn nearest_to(mask: &Mask, left: i64, top: i64, right: i64, bottom: i64, center: (f64, f64)) -> (i64, i64) {
    let part = mask.slice(top as usize, bottom as usize, left as usize, right as usize);
    let (ys, xs) = part.where_();
    let distance = |i: usize| (xs[i] as f64 - center.0).powi(2) + (ys[i] as f64 - center.1).powi(2);
    let index = (0..xs.len()).fold(0, |best, i| if distance(i) < distance(best) { i } else { best });
    (left + xs[index] as i64, top + ys[index] as i64)
}

fn signature(image: &RgbImage, b: [i64; 4]) -> String {
    let small = pil::resize_rgb(&pil::crop(image, b[0], b[1], b[2], b[3]), 12, 12, Filter::Bicubic);
    format!("{:x}", Sha256::digest(small.as_raw()))[..16].to_string()
}

/// How far text ink stands out from its 49 px average.
const INK: i16 = 25;

/// Neutral rocks set apart from their surroundings by brightness, either way.
///
/// Live 4K Vidofnir: grey rocks lit on dark space, dark ones in front of a bright
/// planet or a pale nebula; both differ by 12+ from a 49 px box average, while
/// smooth nebula and planet surfaces do not.
fn contrast_candidates(image: &RgbImage, delta: i16, radius: f64) -> Vec<Candidate> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let gray = pil::convert_l(image);
    let around_plane = pil::box_blur(&gray, radius);
    let luma: Vec<i16> = gray.data.iter().map(|&v| v as i16).collect();
    let around: Vec<i16> = around_plane.data.iter().map(|&v| v as i16).collect();
    let chroma: Vec<i16> = image.pixels().map(|p| {
        let p = p.0.map(i16::from);
        p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])
    }).collect();
    let mut mask = Mask { width: w, height: h, data: (0..w * h).map(|i| (luma[i] - around[i]).abs() >= delta && chroma[i] <= 45 && luma[i] <= 230).collect() };
    hud_free(&mut mask);
    // Darker than the surroundings only: live in Spectris, dark rocks before a
    // bright streaky nebula merged with its streaks in the two-sided mask.
    let mut darker = Mask { width: w, height: h, data: (0..w * h).map(|i| luma[i] <= around[i] - 20 && chroma[i] <= 45).collect() };
    hud_free(&mut darker);
    let gradient: Vec<f32> = (0..w * h).map(|i| {
        let (y, x) = (i / w, i % w);
        let f = |y: usize, x: usize| luma[y * w + x] as f32;
        let rows = if y == 0 { f(1, x) - f(0, x) } else if y == h - 1 { f(y, x) - f(y - 1, x) } else { (f(y + 1, x) - f(y - 1, x)) / 2.0 };
        let columns = if x == 0 { f(y, 1) - f(y, 0) } else if x == w - 1 { f(y, x) - f(y, x - 1) } else { (f(y, x + 1) - f(y, x - 1)) / 2.0 };
        rows.hypot(columns)
    }).collect();
    let body = textured_body(&luma, w, h);
    // Text ink: saturated and set apart from its surroundings. A red nebula is saturated
    // everywhere but smooth: live 2026-12-13 in Spectris, every dark rock before it counted
    // 680-1440 saturated pixels nearby and was taken for a label.
    let ink: Vec<bool> = (0..w * h).map(|i| chroma[i] > 90 && (luma[i] - around[i]).abs() >= INK).collect();
    let mut candidates: Vec<Candidate> = Vec::new();
    let found: Vec<(bool, [i64; 5])> = components(&close(&mask)).into_iter().map(|c| (false, c))
        .chain(components(&close(&darker)).into_iter().map(|c| (true, c))).collect();
    for (dark, [left, top, right, bottom, area]) in found {
        let (width, height) = (right - left, bottom - top);
        // As the brown path: planetoids are bigger than 105 px.
        if !((8..=105).contains(&width) && (8..=105).contains(&height) && area >= 40
             && area as f64 / (width * height) as f64 >= 0.3 && width.max(height) as f64 <= 3.5 * width.min(height) as f64) {
            continue;
        }
        let inside: Vec<f64> = window(&luma, w, h, left, top, right, bottom).iter().map(|&v| v as f64).collect();
        if crate::np::std(&inside) < 6.0 {
            continue;
        }
        // Rocks have shadowed pixels; planet clouds do not.
        let level = crate::cv::median(&window(&around, w, h, left, top, right, bottom).iter().map(|&v| v as f64).collect::<Vec<_>>());
        let drop = level - crate::cv::percentile(&inside, 5.0);
        if dark {
            // A rock's outline is crisp, a wisp's or a cloud's soft.
            let edge = percentile_f32(&window(&gradient, w, h, (left - 4).max(0), (top - 4).max(0), right + 4, bottom + 4), 90.0) as f64;
            let center = ((left + right).div_euclid(2), (top + bottom).div_euclid(2));
            let covered = candidates.iter().any(|row| {
                let b = row.box_;
                b[0] - 10 <= center.0 && center.0 <= b[2] + 10 && b[1] - 10 <= center.1 && center.1 <= b[3] + 10
            });
            if drop < 25.0 || !(0.25 <= edge / drop && edge / drop <= 0.6) || covered {
                continue;
            }
        } else {
            let lit_and_shadowed = width.max(height) <= 40 && drop >= 25.0 && crate::cv::percentile(&inside, 95.0) - level >= 8.0;
            let large = width >= 14 && height >= 12 && area >= 110; // smaller dots: mostly stars
            if !(lit_and_shadowed || (large && crate::cv::percentile(&inside, 10.0) <= 40.0)) {
                continue;
            }
        }
        // Crater spots on a planetoid sit inside a large bright textured body.
        let (cx, cy) = ((left + right).div_euclid(16), (top + bottom).div_euclid(16));
        let blocks = window(&body.data, body.width, body.height, (cx - 8).max(0), (cy - 8).max(0), cx + 9, cy + 9);
        if blocks.iter().filter(|&&v| v).count() as f64 / blocks.len() as f64 > 0.36 {
            continue;
        }
        // Names, markers, quest and sector text are saturated ink of any colour.
        let near = window(&ink, w, h, (left - 10).max(0), (top - 10).max(0), right + 10, bottom + 10);
        if near.iter().filter(|&&c| c).count() > 15 {
            continue;
        }
        let (x, y) = nearest_to(if dark { &darker } else { &mask }, left, top, right, bottom, (width as f64 / 2.0, height as f64 / 2.0));
        candidates.push(Candidate { x, y, box_: [left, top, right, bottom], signature: signature(image, [left, top, right, bottom]), area });
    }
    candidates
}

/// Per 8 x 8 block: bright and textured, as a planetoid's surface is. Sums follow numpy's
/// float32 reduction over the block axes: each row's eight pixels pairwise, rows in turn.
fn textured_body(luma: &[i16], width: usize, height: usize) -> Mask {
    let (h, w) = (height / 8, width / 8);
    let pairwise = |v: &[f32]| ((v[0] + v[1]) + (v[2] + v[3])) + ((v[4] + v[5]) + (v[6] + v[7]));
    Mask::from_fn(w, h, |bx, by| {
        let rows: Vec<[f32; 8]> = (0..8).map(|r| std::array::from_fn(|c| luma[(by * 8 + r) * width + bx * 8 + c] as f32)).collect();
        let total = rows.iter().skip(1).fold(pairwise(&rows[0]), |acc, row| acc + pairwise(row));
        let mean = total / 64.0;
        let squares = rows.iter().map(|row| row.map(|v| (v - mean) * (v - mean))).collect::<Vec<_>>();
        let variance = squares.iter().skip(1).fold(pairwise(&squares[0]), |acc, row| acc + pairwise(row)) / 64.0;
        mean > 30.0 && variance.sqrt() > 8.0
    })
}

fn brown_candidates(image: &RgbImage) -> Vec<Candidate> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let luma = pil::convert_l(image);
    let mut mask = Mask::from_fn(w, h, |x, y| {
        let [r, g, b] = rgb_at(image, x, y).map(f64::from);
        r > 25.0 && r < 180.0 && r > g * 1.04 && r < g * 1.6 && g > b * 1.05 && g < b * 1.9
    });
    hud_free(&mut mask);
    // Close small texture gaps; proposals still require substantial source ink.
    let closed = close(&mask);
    let mut candidates = Vec::new();
    for [left, top, right, bottom, area] in components(&closed) {
        let (width, height) = (right - left, bottom - top);
        if !((12..=105).contains(&width) && (10..=105).contains(&height) && area >= 90 && area as f64 / (width * height) as f64 >= 0.35) {
            continue;
        }
        if window(&mask.data, w, h, left, top, right, bottom).iter().filter(|&&v| v).count() < 60 {
            continue;
        }
        let brightest: Vec<f64> = (top..bottom).flat_map(|y| (left..right).map(move |x| (x, y)))
            .map(|(x, y)| { let p = rgb_at(image, x as usize, y as usize); p[0].max(p[1]).max(p[2]) as f64 }).collect();
        if crate::np::std(&brightest) < 7.0 {
            continue;
        }
        // Rocks stand out from dark space; Hatir's brown nebula and planetoid surfaces do not.
        let pad = 6;
        let (ox0, oy0) = ((left - pad).max(0), (top - pad).max(0));
        let (ox1, oy1) = ((right + pad).min(w as i64), (bottom + pad).min(h as i64));
        let mut outer = Vec::new();
        for y in oy0..oy1 {
            for x in ox0..ox1 {
                if !(left <= x && x < right && top <= y && y < bottom) {
                    outer.push(luma.data[y as usize * w + x as usize] as f64);
                }
            }
        }
        let ring = crate::cv::median(&outer);
        let inner = crate::cv::median(&window(&luma.data, w, h, left, top, right, bottom).iter().map(|&v| v as f64).collect::<Vec<_>>());
        if ring > 20.0 || inner < ring + 8.0 {
            continue;
        }
        // Player names, ship markers and their distances are saturated red ink.
        let mut red_ink = 0;
        for y in (top - 10).max(0)..(bottom + 10).min(h as i64) {
            for x in (left - 10).max(0)..(right + 10).min(w as i64) {
                let p = rgb_at(image, x as usize, y as usize);
                red_ink += (p[0] > 120 && p[0] > 2 * p[1] + 20) as usize;
            }
        }
        if red_ink > 15 {
            continue;
        }
        // Click a source-mask pixel near the center, not a closed-background gap.
        let (x, y) = nearest_to(&mask, left, top, right, bottom, (width as f64 / 2.0, height as f64 / 2.0));
        candidates.push(Candidate { x, y, box_: [left, top, right, bottom], signature: signature(image, [left, top, right, bottom]), area });
    }
    candidates.sort_by_key(|row| -row.area);
    candidates.truncate(64);
    candidates
}

/// Scanned-rock colours on frames resampled from 4K (selected_scan_vision's live
/// bands), as PIL HSV bytes: hue range, minimum saturation, minimum value. Tylium: scanned rocks
/// read saturation 237-255, plain brown ones 112-148 (live 2026-12-28 in Hatir, where at 120 brown
/// rocks and the orange sky were taken for Tylium and four rocks in five paid Water).
pub const SCANNED_BANDS: [(&str, (u8, u8), u8, u8); 3] = [
    ("Tylium", (11, 36), 200, 115), ("Water", (138, 162), 150, 25), ("Titanium", (190, 222), 100, 77)];

#[derive(Clone, Debug, PartialEq)]
pub struct ScannedRock {
    pub x: i64,
    pub y: i64,
    pub area: i64,
    pub resource: &'static str,
    pub box_: [i64; 4],
}

impl ScannedRock {
    pub fn plain(&self) -> Value {
        json!({"x": self.x, "y": self.y, "area": self.area, "resource": self.resource, "box": self.box_})
    }
}

/// Scanned rocks of the given resources in the flight view, largest first.
///
/// Rows are in image pixels; area is in native px. A colour blob is a rock to
/// click, not proof of its resource: selecting it and reading the marker confirms that.
pub fn scanned_rocks(image: &RgbImage, resources: Option<&[&str]>, minimum_area: i64) -> Vec<ScannedRock> {
    let Some((view, factor)) = native_view(image) else { return Vec::new() };
    let hsv: Vec<[u8; 3]> = view.pixels().map(|p| pil::hsv(p[0], p[1], p[2])).collect();
    let (w, h) = (view.width() as usize, view.height() as usize);
    let mut rows = Vec::new();
    for (resource, (low, high), min_s, min_v) in SCANNED_BANDS {
        if resources.is_some_and(|r| !r.contains(&resource)) {
            continue;
        }
        let mut mask = Mask { width: w, height: h, data: hsv.iter().map(|p| low <= p[0] && p[0] <= high && p[1] >= min_s && p[2] >= min_v).collect() };
        hud_free(&mut mask);
        let closed = pil::min_filter(&pil::max_filter(&pil::plane_from_mask(&mask), 3), 3);
        let closed = Mask { width: w, height: h, data: closed.data.iter().map(|&v| v > 0).collect() };
        for [left, top, right, bottom, area] in components(&closed) {
            if area < minimum_area || right - left > 160 || bottom - top > 160 {
                continue;
            }
            let (ys, xs) = mask.slice(top as usize, bottom as usize, left as usize, right as usize).where_();
            if (xs.len() as i64) < minimum_area.div_euclid(2) {
                continue;
            }
            let center = (xs.iter().sum::<usize>() as f64 / xs.len() as f64, ys.iter().sum::<usize>() as f64 / ys.len() as f64);
            let (x, y) = nearest_to(&mask, left, top, right, bottom, center);
            let at = |v: i64| round_int(v as f64 * factor);
            rows.push(ScannedRock { x: at(x), y: at(y), area, resource, box_: [at(left), at(top), at(right), at(bottom)] });
        }
    }
    rows.sort_by_key(|row| -row.area);
    rows
}

/// `clear(x, y)`: dark empty space, off every proposal's box (a click there
/// steers the ship; a click on a rock would select it).
fn clear_point<'a>(image: &RgbImage, rows: &'a [Candidate]) -> impl Fn(i64, i64) -> bool + 'a {
    let unit = image.width() as f64 / 2560.0;
    let luma = pil::convert_l(image);
    let (pad, half) = (round_int(30.0 * unit), round_int(6.0 * unit));
    move |x: i64, y: i64| {
        let (w, h) = (luma.width as i64, luma.height as i64);
        if !(half <= x && x < w - half && half <= y && y < h - half) {
            return false;
        }
        if rows.iter().any(|row| {
            let b = row.box_;
            b[0] - pad <= x && x <= b[2] + pad && b[1] - pad <= y && y <= b[3] + pad
        }) {
            return false;
        }
        // Dark, or an even patch of sky: open space before a bright nebula read 40-90
        // with a spread under 5.
        let patch: Vec<f64> = window(&luma.data, luma.width, luma.height, x - half, y - half, x + half, y + half).iter().map(|&v| v as f64).collect();
        (patch.iter().sum::<f64>() / patch.len() as f64) < 25.0 || crate::np::std(&patch) < 5.0
    }
}

/// An empty-space point inside the densest cluster of proposed rocks: {"x", "y", "rocks"}.
///
/// A left click on empty space steers the ship toward it, so the point keeps clear of
/// every proposal's box and sits on dark pixels. With `choose` (given the distinct clusters,
/// sorted, it returns the index of one) any cluster of at least `minimum` rocks may be taken.
/// With `straight` the cluster needing the smallest turn is taken (along the belt).
pub fn dense_heading(image: &RgbImage, radius: f64, minimum: usize, choose: Option<&mut dyn FnMut(usize) -> usize>,
                     straight: bool) -> Option<Value> {
    let rows = visible_rock_candidates(image);
    if rows.len() < minimum {
        return None;
    }
    let unit = image.width() as f64 / 2560.0;
    let reach = (radius * unit).powi(2);
    let clusters: Vec<Vec<&Candidate>> = rows.iter().map(|row| rows.iter()
        .filter(|other| (((other.x - row.x).pow(2) + (other.y - row.y).pow(2)) as f64) <= reach).collect::<Vec<_>>())
        .filter(|cluster| cluster.len() >= minimum).collect();
    if clusters.is_empty() {
        return None;
    }
    let centroid = |cluster: &[&Candidate]| (cluster.iter().map(|r| r.x).sum::<i64>() as f64 / cluster.len() as f64,
                                             cluster.iter().map(|r| r.y).sum::<i64>() as f64 / cluster.len() as f64);
    let cluster: Vec<&Candidate> = if let Some(choose) = choose {
        let mut distinct: Vec<(Vec<(i64, i64)>, &Vec<&Candidate>)> = Vec::new();
        for cluster in &clusters {
            let mut key: Vec<(i64, i64)> = cluster.iter().map(|r| (r.x, r.y)).collect();
            key.sort();
            match distinct.iter_mut().find(|(k, _)| *k == key) {
                Some(entry) => entry.1 = cluster,
                None => distinct.push((key, cluster)),
            }
        }
        distinct.sort_by(|a, b| a.0.cmp(&b.0));
        distinct[choose(distinct.len())].1.clone()
    } else if straight {
        // Along the belt: the cluster nearest the middle of the view, the smallest turn.
        let middle = (image.width() as f64 / 2.0, image.height() as f64 / 2.0);
        let turn = |cluster: &[&Candidate]| { let (cx, cy) = centroid(cluster); (cx - middle.0).powi(2) + (cy - middle.1).powi(2) };
        clusters.iter().fold(&clusters[0], |best, c| if turn(c) < turn(best) { c } else { best }).clone()
    } else {
        clusters.iter().fold(&clusters[0], |best, c| if c.len() > best.len() { c } else { best }).clone()
    };
    let (cx, cy) = centroid(&cluster);
    let clear = clear_point(image, &rows);
    // Nearest clear point to the centroid, searched on rings of growing radius.
    let step_size = round_int(10.0 * unit).max(1);
    let mut ring = 0;
    while ring < round_int(200.0 * unit) {
        let steps = (ring / 4).max(1);
        for step in 0..steps {
            let angle = 2.0 * std::f64::consts::PI * step as f64 / steps as f64;
            let (x, y) = (round_int(cx + ring as f64 * angle.cos()), round_int(cy + ring as f64 * angle.sin()));
            if clear(x, y) {
                return Some(json!({"x": x, "y": y, "rocks": cluster.len()}));
            }
        }
        ring += step_size;
    }
    None
}

fn point(x: i64, y: i64) -> Value {
    json!({"x": x, "y": y})
}

/// Empty space (dark or even) near the right edge of the view, else the left, clear of
/// the HUD and of every rock: a click there turns the stopped ship that way.
pub fn turn_point(image: &RgbImage) -> Option<Value> {
    let rows = visible_rock_candidates(image);
    let clear = clear_point(image, &rows);
    let unit = image.width() as f64 / 2560.0;
    // The right edge first, then the left (live: the outpost filled the right edge).
    let columns: Vec<i64> = (0..7).map(|i| 1950 - 40 * i).chain((0..7).map(|i| 610 + 40 * i)).collect();
    for nx in columns {
        for ny in [560, 480, 640, 400, 720, 320, 800] {
            let (x, y) = (round_int(nx as f64 * unit), round_int(ny as f64 * unit));
            if clear(x, y) {
                return Some(point(x, y));
            }
        }
    }
    None
}

/// Empty space near the top of the view (`up`), else near the bottom, clear of the
/// HUD and of every rock: a right-click there pitches the ship that way.
pub fn pitch_point(image: &RgbImage, up: bool) -> Option<Value> {
    let rows = visible_rock_candidates(image);
    let clear = clear_point(image, &rows);
    let unit = image.width() as f64 / 2560.0;
    let ys = if up { [240, 290, 340] } else { [960, 930, 990] };
    for ny in ys {
        for nx in [1280, 1180, 1380, 1080, 1480, 980, 1580] {
            let (x, y) = (round_int(nx as f64 * unit), round_int(ny as f64 * unit));
            if clear(x, y) {
                return Some(point(x, y));
            }
        }
    }
    None
}

/// The empty space nearest (x, y), within `reach` of the view's height, clear of every rock, the HUD
/// and the own ship in the middle: a right-click there turns the ship that way. The chat panel is
/// kept clear of at the HUD's factor `scale`: live 2026-12-24 at 1.51 it swallowed the clicks 28
/// degrees left and 10.8 down, and the ship did not turn.
pub fn clear_near(image: &RgbImage, x: i64, y: i64, reach: f64, scale: Option<f64>) -> Option<(i64, i64)> {
    let rows = visible_rock_candidates(image);
    let clear = clear_point(image, &rows);
    let (unit, middle) = (image.height() as f64 / 1440.0, image.width() as f64 / 2.0);
    let (chat_right, chat_top) = crate::combat_log::panel(image, scale);
    let free = |x: i64, y: i64| {
        let (across, down) = ((x as f64 - middle).abs() / unit, y as f64 / unit);
        !(x as f64 <= chat_right && y as f64 >= chat_top) && across <= 690.0 && (230.0..=970.0).contains(&down) && !(across < 200.0 && (610.0..=930.0).contains(&down))
    };
    let step = round_int(12.0 * unit).max(1);
    let rings = (reach * image.height() as f64) as i64 / step;
    for ring in 0..=rings {
        let around = (ring * 6).max(1);
        for i in 0..around {
            let angle = 2.0 * std::f64::consts::PI * i as f64 / around as f64;
            let at = (x + round_int((ring * step) as f64 * angle.cos()), y + round_int((ring * step) as f64 * angle.sin()));
            if free(at.0, at.1) && clear(at.0, at.1) {
                return Some(at);
            }
        }
    }
    None
}

pub const BRIGHT_VIEW: i64 = 70; // median luma of the view: live, 11-19 in dark space, 84-126 before a bright nebula

/// Median brightness of the game view (HUD edges left out), 0-255.
pub fn view_brightness(image: &RgbImage) -> i64 {
    let luma = pil::gray_resized(image, 384, 216);
    crate::cv::median(&window(&luma.data, 384, 216, 40, 20, 300, 160).iter().map(|&v| v as f64).collect::<Vec<_>>()) as i64
}

pub const BRIGHT_CARD: i64 = 90; // median luma behind the target card: live 13-31 in dark space, 103-189 when its text failed

/// Median brightness behind the target card, top centre-left of the view.
pub fn card_brightness(image: &RgbImage) -> i64 {
    let luma = pil::convert_l(image);
    let (h, w) = (luma.height as f64, luma.width as f64);
    crate::cv::median(&window(&luma.data, luma.width, luma.height, (0.26 * w) as i64, (0.02 * h) as i64, (0.39 * w) as i64, (0.13 * h) as i64)
        .iter().map(|&v| v as f64).collect::<Vec<_>>()) as i64
}

pub fn too_bright(image: &RgbImage) -> bool {
    view_brightness(image) > BRIGHT_VIEW || card_brightness(image) > BRIGHT_CARD
}

/// The clear turn point (as turn_point's, either edge) with the darkest sky around it, or None.
pub fn darkest_turn_point(image: &RgbImage) -> Option<Value> {
    let rows = visible_rock_candidates(image);
    let clear = clear_point(image, &rows);
    let unit = image.width() as f64 / 2560.0;
    let luma = pil::convert_l(image);
    let radius = round_int(80.0 * unit);
    let mut best: Option<(f64, (i64, i64))> = None;
    let columns: Vec<i64> = (0..7).map(|i| 1950 - 40 * i).chain((0..7).map(|i| 610 + 40 * i)).collect();
    for nx in columns {
        for ny in [560, 480, 640, 400, 720, 320, 800] {
            let (x, y) = (round_int(nx as f64 * unit), round_int(ny as f64 * unit));
            if !clear(x, y) {
                continue;
            }
            let patch = window(&luma.data, luma.width, luma.height, x - radius, y - radius, x + radius, y + radius);
            let darkness = patch.iter().map(|&v| v as f64).sum::<f64>() / patch.len() as f64;
            if best.is_none_or(|b| darkness < b.0) {
                best = Some((darkness, (x, y)));
            }
        }
    }
    best.map(|(_, (x, y))| point(x, y))
}

/// Coarse stationary-view guard; dynamic HUD and our ship are excluded.
pub fn view_fingerprint(image: &RgbImage) -> Option<Vec<u8>> {
    let (view, _) = native_view(image)?;
    let mut small = pil::gray_resized(&view, 160, 90).data;
    for y in 0..90 {
        for x in 0..160 {
            if y < 13 || y >= 58 || x >= 125 || ((39..58).contains(&y) && (67..92).contains(&x)) {
                small[y * 160 + x] = 0;
            }
        }
    }
    Some(small)
}

pub fn same_view(first: Option<&[u8]>, current: Option<&[u8]>) -> bool {
    let (Some(first), Some(current)) = (first, current) else { return false };
    if first.len() != 14400 || current.len() != 14400 {
        return false;
    }
    let delta: Vec<i16> = first.iter().zip(current).map(|(&a, &b)| (a as i16 - b as i16).abs()).collect();
    delta.iter().map(|&d| d as i64).sum::<i64>() as f64 / 14400.0 <= 3.0
        && delta.iter().filter(|&&d| d > 32).count() as f64 / 14400.0 <= 0.025
}
