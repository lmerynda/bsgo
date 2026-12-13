//! Read only calibrated visible HUD pixels. No game input or process inspection (`hud-reader/hud_reader.py`).
//!
//! Deviations: the module is a normal crate module (Python loaded it by path). Reads return
//! `(value, reason, confidence)` tuples; `read` returns the Python dict as a JSON map in
//! the same key order. The calibration CLI (`--calibrate`, `--serve`, `--watch-directory`) is
//! not ported: the runtime calls `HudReader::read`, and `build_templates`' crops
//! (hp-4292/4366/3338-current.png) are not in the repository.

use crate::large_hud_reader::LargeHudReader;
use crate::np::{Mask, runs};
use crate::pil::{self, Filter};
use crate::pyjson::{float, round_to};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub type Box4 = (i64, i64, i64, i64);
pub const DISTANCE: Box4 = (710, 138, 804, 154);
pub const SPEED: Box4 = (1360, 1112, 1440, 1138);
pub const TITLE: Box4 = (724, 52, 950, 68);
pub const TARGET_HP: Box4 = (797, 76, 945, 90);

/// A read: value, rejection reason, confidence.
pub type Read<T> = (Option<T>, Option<&'static str>, f64);

/// The folder holding hud_reader's calibration files (`tools/hud-reader`).
pub fn root() -> PathBuf {
    crate::fixtures::repo_root().join("tools").join("hud-reader")
}

pub fn white(image: &RgbImage, b: Box4, threshold: u8) -> Mask {
    let crop = pil::crop(image, b.0, b.1, b.2, b.3);
    let (w, h) = (crop.width() as usize, crop.height() as usize);
    let raw = crop.as_raw();
    Mask::from_fn(w, h, |x, y| {
        let p = &raw[(y * w + x) * 3..(y * w + x) * 3 + 3];
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        lo >= threshold && (hi - lo) < 65
    })
}

pub fn trim(mask: &Mask) -> Option<Mask> {
    mask.trim()
}

/// Column-separated glyphs: (start, end, trimmed raster).
pub fn glyphs(mask: &Mask) -> Vec<(usize, usize, Mask)> {
    runs(&mask.any_columns()).into_iter().map(|(a, b)| (a, b, mask.columns(a, b).trim().unwrap())).collect()
}

/// Remove detached scene components outside the anchored restart text area.
///
/// Legal speed strokes occupy rows 4..21 and columns 28..77. A component
/// touching that area remains intact, including any attached clipping/noise.
pub fn discard_speed_padding(mask: &mut Mask) {
    let mut seen = Mask::new(mask.width, mask.height);
    let (ys, xs) = mask.where_();
    for (y, x) in ys.into_iter().zip(xs) {
        if seen.get(y, x) {
            continue;
        }
        let mut pending = vec![(y, x)];
        seen.set(y, x, true);
        let mut component = Vec::new();
        let mut touches_text = false;
        while let Some((cy, cx)) = pending.pop() {
            component.push((cy, cx));
            touches_text |= (4..22).contains(&cy) && (28..78).contains(&cx);
            for ny in cy.saturating_sub(1)..(cy + 2).min(mask.height) {
                for nx in cx.saturating_sub(1)..(cx + 2).min(mask.width) {
                    if mask.get(ny, nx) && !seen.get(ny, nx) {
                        seen.set(ny, nx, true);
                        pending.push((ny, nx));
                    }
                }
            }
        }
        if !touches_text {
            for (cy, cx) in component {
                mask.set(cy, cx, false);
            }
        }
    }
}

/// A glyph resized to 12 x 10 with NEAREST.
pub fn normalize(mask: &Mask) -> Mask {
    let out = pil::resize(&pil::plane_from_mask(mask), 12, 10, Filter::Nearest);
    Mask { width: 12, height: 10, data: out.data.iter().map(|&v| v > 0).collect() }
}

fn bank(value: &Value) -> BTreeMap<String, Vec<Mask>> {
    value.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_array().unwrap().iter().map(Mask::from_json).collect())).collect()
}

/// Python's `datetime.now(timezone.utc).isoformat()`.
pub fn utc_now_iso() -> String {
    let now = chrono::Utc::now();
    let micros = now.timestamp_subsec_micros();
    if micros == 0 {
        now.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        format!("{}.{micros:06}+00:00", now.format("%Y-%m-%dT%H:%M:%S"))
    }
}

/// Python's `time.time()`.
pub fn wall_time() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

fn round3(v: f64) -> f64 {
    round_to(v, 3)
}

pub struct HudReader {
    pub profile: String,
    pub speed_raster: String,
    large: Option<std::sync::Arc<LargeHudReader>>,
    pub distance_box: Box4,
    pub speed_box: Box4,
    pub title_box: Box4,
    title: Mask,
    templates: BTreeMap<String, Vec<Mask>>,
    hp_templates: BTreeMap<String, Vec<Mask>>,
}

impl HudReader {
    pub fn new(profile: &str, speed_raster: &str) -> Result<Self, String> {
        if profile == "largehud-20261003" {
            if speed_raster != "native" {
                return Err("Large HUD requires native pixels".into());
            }
            return Ok(HudReader {
                profile: profile.into(), speed_raster: speed_raster.into(), large: Some(std::sync::Arc::new(LargeHudReader::new())),
                distance_box: DISTANCE, speed_box: SPEED, title_box: TITLE, title: Mask::new(0, 0),
                templates: BTreeMap::new(), hp_templates: BTreeMap::new(),
            });
        }
        if profile != "original" && profile != "restart-20261001" {
            return Err("Unknown HUD calibration profile".into());
        }
        if !(speed_raster == "native" || speed_raster == "box_3840_to_2560") || (speed_raster != "native" && profile != "restart-20261001") {
            return Err("Unsupported speed raster calibration".into());
        }
        let restart = profile == "restart-20261001";
        let data: Value = serde_json::from_slice(&std::fs::read(root().join("templates.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut templates = bank(&data["digits"]);
        let mut hp_templates = bank(&data["hp_digits"]);
        let mut title = Mask::from_json(&data["asteroid_title"]);
        if restart {
            let calibration: Value = serde_json::from_slice(&std::fs::read(root().join("restart-calibration.json")).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            title = Mask::from_json(&calibration["asteroid_title"]);
            templates = bank(&calibration["distance_digits"]);
            if calibration.get("hp_digits").is_some() {
                hp_templates = bank(&calibration["hp_digits"]);
            }
        }
        Ok(HudReader {
            profile: profile.into(),
            speed_raster: speed_raster.into(),
            large: None,
            distance_box: if restart { (710, 137, 804, 153) } else { DISTANCE },
            speed_box: if restart { (1360, 1113, 1440, 1139) } else { SPEED },
            // Complete restart title occupies x729..824, y56..65. Crop exactly that
            // anchored text area; stars in exterior padding must not alter letter geometry.
            title_box: if restart { (729, 56, 825, 66) } else { TITLE },
            title,
            templates,
            hp_templates,
        })
    }

    /// The large-HUD reader behind the `largehud-20261003` profile (Python's `_large`).
    pub fn large(&self) -> Option<&std::sync::Arc<LargeHudReader>> {
        self.large.as_ref()
    }

    fn restart(&self) -> bool {
        self.profile == "restart-20261001"
    }

    /// Sorted (error, digit) over every digit of the bank.
    pub fn font_scores(&self, g: &Mask, name: &str) -> Vec<(f64, String)> {
        let bank = if name == "distance" { &self.templates } else { &self.hp_templates };
        let n = normalize(g);
        let mut scores: Vec<(f64, String)> = "0123456789"
            .chars()
            .map(|d| {
                let d = d.to_string();
                let error = bank[&d].iter().map(|t| n.mismatch(t)).fold(f64::INFINITY, f64::min);
                (error, d)
            })
            .collect();
        scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
        scores
    }

    pub fn distance_mask(&self, image: &RgbImage) -> Mask {
        let mut mask = white(image, self.distance_box, 160);
        if self.restart() {
            let pieces = glyphs(&mask);
            // Observed isolated stars within the first three exterior columns.
            if pieces.len() > 1 && pieces[0].0 <= 2 && pieces[0].1 - pieces[0].0 == 1
                && pieces[0].2.shape() == (1, 1) && pieces[1].0 >= 6 {
                let c = pieces[0].0;
                mask.fill(0, mask.height, c, c + 1, false);
            }
            let pieces = glyphs(&mask);
            // A retained 1825 m frame contains one isolated scene pixel in the ordinary gap.
            let dots: Vec<usize> = pieces.iter().enumerate().filter(|(_, p)| p.2.shape() == (1, 1)).map(|(i, _)| i).collect();
            if dots.len() == 1 && 0 < dots[0] && dots[0] < pieces.len() - 1 {
                let i = dots[0];
                let (left, right) = (&pieces[i - 1], &pieces[i + 1]);
                let gap = right.0 as i64 - left.1 as i64;
                if (2..=8).contains(&gap)
                    && [left, right].iter().all(|p| (9..=11).contains(&p.2.height) && (3..=14).contains(&p.2.width)) {
                    let c = pieces[i].0;
                    mask.fill(0, mask.height, c, c + 1, false);
                }
            }
        }
        // One measured bright raster/background pixel extends a complete 6 into row 1.
        if !mask.rows(0, 1).any() && mask.rows(1, 2).count() == 1 {
            let x = mask.rows(1, 2).data.iter().position(|&v| v).unwrap();
            let core = glyphs(&mask.rows(2, 12)).into_iter().find(|(a, b, _)| *a <= x && x < *b).map(|g| g.2);
            if let Some(core) = core
                && core.height == 10 {
                let scores = self.font_scores(&core, "distance");
                if scores[0].0 <= 0.05 && scores[1].0 - scores[0].0 >= 0.10 {
                    mask.set(1, x, false);
                }
            }
        }
        mask
    }

    fn edges_touched(mask: &Mask) -> bool {
        mask.rows(0, 2).any() || mask.rows(mask.height.saturating_sub(2), mask.height).any()
            || mask.columns(0, 2).any() || mask.columns(mask.width.saturating_sub(2), mask.width).any()
    }

    pub fn distance(&self, image: &RgbImage) -> Read<i64> {
        let mask = self.distance_mask(image);
        let pieces = glyphs(&mask);
        if !(1..=6).contains(&pieces.len()) {
            return (None, Some("absent_or_invalid_digit_count"), 0.0);
        }
        if Self::edges_touched(&mask) {
            return (None, Some("clipped_distance"), 0.0);
        }
        let center = (pieces[0].0 + pieces.last().unwrap().1) as f64 / 2.0 + self.distance_box.0 as f64;
        if (center - 756.5).abs() > 2.0 {
            return (None, Some("distance_alignment_or_partial_read"), 0.0);
        }
        let mut text = String::new();
        let mut confidence = 1.0f64;
        for (_, _, g) in &pieces {
            if !(9..=11).contains(&g.height) || !(3..=14).contains(&g.width) {
                return (None, Some("incomplete_distance_glyph"), 0.0);
            }
            let scores = self.font_scores(g, "distance");
            let (best, ch) = (&scores[0].0, &scores[0].1);
            let margin = scores[1].0 - best;
            if *best > 0.20 || margin < 0.035 {
                return (None, Some("ambiguous_distance_glyph"), round3(1.0 - best));
            }
            text.push_str(ch);
            confidence = confidence.min(1.0 - best);
        }
        if text.len() > 1 && text.starts_with('0') {
            return (None, Some("unexpected_leading_zero"), confidence);
        }
        (Some(text.parse().unwrap()), None, round3(confidence))
    }

    pub fn speed(&self, image: &RgbImage) -> Read<f64> {
        // Variable-width seven-segment display, including narrow 1 and decimal.
        let mut a = white(image, self.speed_box, 160);
        let original = self.profile == "original";
        if self.restart() {
            discard_speed_padding(&mut a);
        }
        // Measured scene highlights are separate components wholly left of every legal glyph.
        for (start, end, _) in glyphs(&a) {
            if end <= 18 && !a.slice(20, a.height, start, end).any() {
                a.fill(0, a.height, start, end, false);
            }
        }
        if self.restart() {
            // A separate 3x4, nine-pixel scene highlight in the extreme lower-left padding.
            for (start, end, component) in glyphs(&a) {
                if end <= 5 && component.height <= 4 && component.width <= 3 && component.count() <= 9
                    && !a.slice(0, 22, start, end).any() {
                    a.fill(0, a.height, start, end, false);
                }
            }
        }
        if a.rows(0, 4).any() || a.rows(22, a.height).any() || a.columns(0, 2).any() || a.columns(a.width - 2, a.width).any() {
            return (None, Some("clipped_or_shifted_speed"), 0.0);
        }
        let patterns: [(&str, char); 10] = [
            ("1110111", '0'), ("0010010", '1'), ("1011101", '2'), ("1011011", '3'), ("0111010", '4'),
            ("1101011", '5'), ("1101111", '6'), ("1010010", '7'), ("1111111", '8'), ("1111011", '9'),
        ];
        // order: top, upper-left, upper-right, middle, lower-left, lower-right, bottom
        let regions = [(3, 0, 9, 2), (0, 3, 3, 7), (9, 3, 12, 7), (3, 8, 9, 10), (0, 11, 3, 15), (9, 11, 12, 15), (3, 16, 9, 18)];
        let mut digits: Vec<char> = Vec::new();
        let mut confidence = 1.0f64;
        let mut decimal_at: Option<usize> = None;
        let mut previous_end: Option<usize> = None;
        for (x, end, component) in glyphs(&a) {
            let decimal_shapes: &[(usize, usize)] = if original { &[(2, 2), (2, 3)] } else { &[(3, 3)] };
            let decimal_top = if original { 20 } else { 19 };
            if decimal_shapes.contains(&component.shape()) {
                if !a.slice(decimal_top, 22, x, end).all() || a.slice(0, decimal_top, x, end).any() {
                    return (None, Some("invalid_speed_decimal_position"), 0.0);
                }
                match previous_end {
                    Some(p) if (2..=6).contains(&(x as i64 - p as i64)) => {}
                    _ => return (None, Some("speed_decimal_spacing_or_partial_read"), 0.0),
                }
                if decimal_at.is_some() {
                    return (None, Some("multiple_speed_decimals"), 0.0);
                }
                decimal_at = Some(digits.len());
                continue;
            }
            previous_end = Some(end);
            if end - x <= 4 {
                let narrow = a.columns(x, end);
                let widths: &[usize] = if original { &[2, 3] } else { &[3] };
                let mut variants: Vec<(usize, usize, usize, usize)> = if original {
                    vec![(16, 5, 21, 14), (17, 5, 22, 14)]
                } else {
                    vec![(18, 4, 22, 13), (18, 4, 22, 14)]
                };
                if !original && self.speed_raster == "box_3840_to_2560" {
                    variants.extend([(16, 5, 21, 14), (16, 5, 21, 13)]);
                }
                let rows_all = |m: &Mask| m.any_rows().iter().all(|&v| v);
                let complete = variants.iter().any(|&(height, first_row, last_row, lower)| {
                    component.height == height
                        && !narrow.rows(0, first_row).any()
                        && !narrow.rows(last_row, narrow.height).any()
                        && rows_all(&narrow.rows(first_row, 12))
                        && !narrow.rows(12, lower).any()
                        && rows_all(&narrow.rows(lower, last_row))
                });
                let bands = narrow.rows(7, 11).mean().min(narrow.rows(15, 19).mean());
                if !widths.contains(&(end - x)) || !complete || bands < 0.66 {
                    return (None, Some("incomplete_or_ambiguous_speed_one"), 0.0);
                }
                confidence = confidence.min(bands);
                digits.push('1');
                continue;
            }
            if !(10..=12).contains(&(end - x)) {
                return (None, Some("speed_glyph_width"), 0.0);
            }
            let g0 = a.slice(4, 22, x, end);
            let g = match g0.width {
                11 => Mask::from_fn(12, g0.height, |xx, yy| xx < 11 && g0.get(yy, xx)),
                10 => Mask::from_fn(12, g0.height, |xx, yy| xx >= 2 && g0.get(yy, xx - 2)),
                _ => g0,
            };
            let fractions: Vec<f64> = regions.iter().map(|&(x0, y0, x1, y1)| g.slice(y0, y1, x0, x1).mean()).collect();
            if fractions.iter().any(|&f| 0.20 < f && f < 0.55) {
                return (None, Some("ambiguous_speed_segment"), 0.0);
            }
            let key: String = fractions.iter().map(|&f| if f >= 0.55 { '1' } else { '0' }).collect();
            let Some(&(_, digit)) = patterns.iter().find(|(k, _)| *k == key) else {
                return (None, Some("invalid_speed_segments"), 0.0);
            };
            if digit == '4' {
                let heights: &[usize] = if original { &[16, 17] } else { &[18] };
                let (first_row, last_row) = if original { (5, 20) } else { (4, 21) };
                let native_four = heights.contains(&component.height) && !a.slice(0, first_row, x, end).any()
                    && a.slice(first_row, first_row + 1, x, end).any() && a.slice(last_row, last_row + 1, x, end).any();
                let rows_all = |m: &Mask| m.any_rows().iter().all(|&v| v);
                let box_four = self.speed_raster == "box_3840_to_2560"
                    && component.height == 17 && a.slice(4, 5, x, end).count() == 1 && a.get(4, x)
                    && a.slice(20, 21, x, end).count() == 2 && a.slice(20, 21, end - 2, end).all()
                    && !a.slice(0, 4, x, end).any() && !a.slice(21, a.height, x, end).any()
                    && rows_all(&a.slice(6, 11, x, x + 3))
                    && rows_all(&a.slice(14, 20, end - 3, end));
                if !(native_four || box_four) {
                    return (None, Some("incomplete_speed_four"), 0.0);
                }
            } else if !(17..=18).contains(&component.height) {
                return (None, Some("incomplete_speed_glyph"), 0.0);
            }
            digits.push(digit);
            confidence = confidence.min(fractions.iter().map(|&f| f.max(1.0 - f)).fold(f64::INFINITY, f64::min));
        }
        let Some(decimal_at) = decimal_at.filter(|d| (1..=2).contains(d) && digits.len() == d + 1) else {
            return (None, Some("missing_or_invalid_speed_decimal"), 0.0);
        };
        let text: String = digits[..decimal_at].iter().collect::<String>() + "." + &digits[digits.len() - 1].to_string();
        let value: f64 = text.parse().unwrap();
        if value > 44.0 {
            return (None, Some("speed_out_of_range"), 0.0);
        }
        (Some(value), None, round3(confidence))
    }

    pub fn hp_mask(&self, image: &RgbImage) -> Mask {
        let mut mask = white(image, TARGET_HP, 160);
        if self.restart() {
            // The new raster blends the thin separator with its red bar: a chroma allowance there only.
            let crop = pil::crop(image, TARGET_HP.0, TARGET_HP.1, TARGET_HP.2, TARGET_HP.3);
            for y in 0..mask.height {
                for x in 68..79 {
                    let p = crop.get_pixel(x as u32, y as u32).0;
                    let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
                    mask.set(y, x, lo >= 153 && hi - lo <= 102);
                }
            }
        }
        mask
    }

    pub fn maximum_hp(&self, image: &RgbImage) -> Read<i64> {
        let pieces: Vec<_> = glyphs(&self.hp_mask(image)).into_iter().filter(|p| p.0 < 139).collect();
        if !(6..=9).contains(&pieces.len()) {
            return (None, Some("invalid_target_hp_format"), 0.0);
        }
        let (slash_start, slash_end, slash) = &pieces[pieces.len() - 5];
        let (h, w) = slash.shape();
        if !(9..=10).contains(&h) || !(5..=6).contains(&w) {
            return (None, Some("missing_target_hp_separator"), 0.0);
        }
        let (ys, xs) = slash.where_();
        let diagonal_error = ys.iter().zip(&xs)
            .map(|(&y, &x)| (x as f64 / (w - 1) as f64 + y as f64 / (h - 1) as f64 - 1.0).abs())
            .fold(f64::NEG_INFINITY, f64::max);
        let (start_range, end_range) = if self.profile == "original" { ((67, 69), (72, 75)) } else { ((70, 71), (76, 76)) };
        let distinct_rows = ys.iter().collect::<std::collections::BTreeSet<_>>().len();
        let widest_row = slash.row_counts().into_iter().max().unwrap();
        if !(start_range.0..=start_range.1).contains(slash_start) || !(end_range.0..=end_range.1).contains(slash_end)
            || !slash.get(0, w - 1) || !slash.get(h - 1, 0)
            || !(9..=16).contains(&ys.len()) || distinct_rows < (h * 3 + 3) / 4
            || widest_row > 2 || diagonal_error > 0.20 {
            return (None, Some("invalid_target_hp_separator"), 0.0);
        }
        let mut value = String::new();
        let mut confidence = 1.0f64;
        for (_, _, g) in &pieces[pieces.len() - 4..] {
            if !(9..=11).contains(&g.height) || !(3..=14).contains(&g.width) {
                return (None, Some("incomplete_maximum_hp_glyph"), 0.0);
            }
            let scores = self.font_scores(g, "hp");
            let best = scores[0].0;
            if best > 0.20 || scores[1].0 - best < 0.035 {
                return (None, Some("ambiguous_maximum_hp_glyph"), round3(1.0 - best));
            }
            value.push_str(&scores[0].1);
            confidence = confidence.min(1.0 - best);
        }
        if value.starts_with('0') {
            return (None, Some("unexpected_maximum_hp_leading_zero"), confidence);
        }
        (Some(value.parse().unwrap()), None, round3(confidence))
    }

    /// Bounded context for an LLM; never promotes an invalid control read.
    pub fn font_alternatives(&self, image: &RgbImage, field: &str, reason: &str) -> Map<String, Value> {
        let mut info = Map::new();
        info.insert("reason".into(), json!(reason));
        info.insert("for_context_only".into(), json!(true));
        info.insert("scores_are_probabilities".into(), json!(false));
        info.insert("geometry_complete".into(), json!(false));
        info.insert("glyphs".into(), json!([]));
        info.insert("possible_values".into(), json!([]));
        let ambiguous = if field == "distance" { "ambiguous_distance_glyph" } else { "ambiguous_maximum_hp_glyph" };
        if reason != ambiguous {
            return info;
        }
        let (pieces, bank, origin) = if field == "distance" {
            let mask = self.distance_mask(image);
            let pieces = glyphs(&mask);
            let origin = self.distance_box.0;
            if !(1..=6).contains(&pieces.len()) || Self::edges_touched(&mask)
                || ((pieces[0].0 + pieces.last().unwrap().1) as f64 / 2.0 + origin as f64 - 756.5).abs() > 2.0 {
                return info;
            }
            (pieces, "distance", origin)
        } else {
            let all: Vec<_> = glyphs(&self.hp_mask(image)).into_iter().filter(|p| p.0 < 139).collect();
            let pieces: Vec<_> = all[all.len().saturating_sub(4)..].to_vec();
            if pieces.len() != 4 {
                return info;
            }
            (pieces, "hp", TARGET_HP.0)
        };
        if pieces.iter().any(|(_, _, g)| !(9..=11).contains(&g.height) || !(3..=14).contains(&g.width)) {
            return info;
        }
        info.insert("geometry_complete".into(), json!(true));
        let mut beam: Vec<(String, f64, f64)> = vec![(String::new(), 0.0, 1.0)];
        let mut glyph_rows = Vec::new();
        for (index, (start, end, g)) in pieces.iter().enumerate() {
            let scores = self.font_scores(g, bank);
            let choices: Vec<(f64, String)> = scores[..2].iter()
                .filter(|(error, _)| *error <= 0.30 && error - scores[0].0 <= 0.08).cloned().collect();
            glyph_rows.push(json!({"index": index, "x": origin + *start as i64, "width": end - start,
                "choices": choices.iter().map(|(error, digit)| json!({"digit": digit, "match_score": float(round3(1.0 - error))})).collect::<Vec<_>>()}));
            let mut next: Vec<(String, f64, f64)> = beam.iter()
                .flat_map(|(text, total, confidence)| choices.iter().map(move |(error, digit)| (format!("{text}{digit}"), total + error, confidence.min(1.0 - error))))
                .collect();
            next.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
            next.truncate(4);
            beam = next;
        }
        info.insert("glyphs".into(), Value::Array(glyph_rows));
        let n = pieces.len() as f64;
        info.insert("possible_values".into(), Value::Array(beam.iter()
            .filter(|(text, _, _)| text.len() == 1 || !text.starts_with('0'))
            .map(|(text, total, confidence)| json!({"value": text.parse::<i64>().unwrap(),
                "match_score": float(round3(1.0 - total / n)), "minimum_digit_match": float(round3(*confidence))}))
            .collect()));
        info
    }

    pub fn read(&self, image: &RgbImage, captured_at: Option<f64>) -> Map<String, Value> {
        if let Some(large) = &self.large {
            return large.read(image, captured_at);
        }
        let started = std::time::Instant::now();
        let mut result = Map::new();
        result.insert("utc".into(), json!(utc_now_iso()));
        result.insert("distance".into(), Value::Null);
        result.insert("speed".into(), Value::Null);
        result.insert("valid".into(), json!(false));
        result.insert("reasons".into(), json!([]));
        result.insert("calibrated_size".into(), json!([2560, 1440]));
        result.insert("calibration_profile".into(), json!(self.profile));
        if image.dimensions() != (2560, 1440) {
            result.insert("reasons".into(), json!(["layout_size_mismatch"]));
            return result;
        }
        let (distance, de, dc) = self.distance(image);
        let (speed, se, sc) = self.speed(image);
        let title_mask = white(image, self.title_box, 160);
        let title = title_mask.trim();
        let title_pieces = glyphs(&title_mask);
        let complete_title = self.profile == "original"
            || (title_pieces.len() == 8 && title_pieces.iter().all(|(_, _, g)| (8..=10).contains(&g.height) && (2..=14).contains(&g.width)));
        let mut asteroid = false;
        if complete_title && let Some(title) = &title && title.shape() == self.title.shape() {
            asteroid = title.mismatch(&self.title) < 0.13;
        }
        result.insert("distance".into(), json!(distance));
        result.insert("speed".into(), speed.map_or(Value::Null, float));
        result.insert("asteroid_selected".into(), json!(asteroid));
        result.insert("distance_confidence".into(), float(dc));
        result.insert("speed_confidence".into(), float(sc));
        // Visible identity guard only: quantized portrait and title.
        let portrait = pil::gray_resized(&pil::crop(image, 726, 70, 789, 138), 12, 12);
        let (maximum_hp, hp_reason, hp_confidence) = if asteroid { self.maximum_hp(image) } else { (None, None, 0.0) };
        result.insert("target_max_hp".into(), json!(maximum_hp));
        // Python's non-asteroid confidence is the int 0.
        result.insert("target_hp_confidence".into(), if asteroid { float(hp_confidence) } else { json!(0) });
        result.insert("target_identity".into(),
            if asteroid && let Some(m) = maximum_hp { json!(format!("asteroid:hp:{m}")) } else { Value::Null });
        result.insert("target_portrait".into(),
            if asteroid { json!(portrait.data.iter().map(|v| v / 32).collect::<Vec<u8>>()) } else { Value::Null });
        let mut reasons: Vec<&str> = [de, se, hp_reason, if asteroid { None } else { Some("asteroid_title_not_verified") }]
            .into_iter().flatten().collect();
        let mut uncertainty = Map::new();
        for (field, reason) in [("distance", de), ("target_max_hp", hp_reason)] {
            if let Some(reason) = reason {
                uncertainty.insert(field.into(), Value::Object(self.font_alternatives(image, field, reason)));
            }
        }
        if let Some(se) = se {
            uncertainty.insert("speed".into(), json!({"reason": se, "for_context_only": true, "possible_values": [],
                "note": "No speed alternatives asserted for a rejected segment or decimal shape."}));
        }
        let stale = captured_at.map(|captured_at| {
            let age = wall_time() - captured_at;
            (round_to(age * 1000.0, 2), !(0.0..=2.5).contains(&age))
        });
        if stale.is_some_and(|s| s.1) {
            reasons.push("stale_or_future_frame");
        }
        result.insert("reasons".into(), json!(reasons));
        if !uncertainty.is_empty() {
            result.insert("ocr_uncertainty".into(), Value::Object(uncertainty));
        }
        if let Some((age_ms, _)) = stale {
            result.insert("frame_age_ms".into(), float(age_ms));
        }
        result.insert("valid".into(), json!(reasons.is_empty()));
        result.insert("recognition_ms".into(), float(round_to(started.elapsed().as_secs_f64() * 1000.0, 3)));
        result
    }
}
