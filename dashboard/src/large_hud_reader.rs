//! Explicit native enlarged-HUD development profile; no input or auto-layout guessing
//! (`hud-reader/large_hud_reader.py`).
//!
//! Deviations: `speed(image, **options)` takes a `SpeedOptions`; calibration JSON is parsed
//! once into typed banks; `read` returns the Python dict as a JSON map in its key order.

use crate::hud_reader::{Box4, Read, normalize, wall_time};
use crate::np::{Mask, runs};
use crate::pil;
use crate::pyjson::{float, round_to};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

pub const PROFILE: &str = "largehud-20261003";

/// (left, right, top, raster): a column run with its rows trimmed.
pub type Piece = (usize, usize, usize, Mask);

pub fn mask(image: &RgbImage, b: Box4, minimum_brightness: u8) -> Mask {
    crate::hud_reader::white(image, b, minimum_brightness)
}

pub fn pieces(a: &Mask) -> Vec<Piece> {
    runs(&a.any_columns())
        .into_iter()
        .map(|(left, right)| {
            let rows = a.columns(left, right).any_rows();
            let top = rows.iter().position(|&v| v).unwrap();
            let bottom = rows.iter().rposition(|&v| v).unwrap();
            (left, right, top, a.slice(top, bottom + 1, left, right))
        })
        .collect()
}

pub fn normalized(a: &Mask) -> Mask {
    normalize(a)
}

fn box4(value: &Value) -> Box4 {
    let v: Vec<i64> = value.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
    (v[0], v[1], v[2], v[3])
}

fn bounds(glyphs: &[Piece]) -> Vec<[usize; 4]> {
    glyphs.iter().map(|(l, r, t, g)| [*l, *r, *t, g.height]).collect()
}

fn bounds_json(value: &Value) -> Vec<[usize; 4]> {
    value.as_array().unwrap().iter().map(|b| {
        let v: Vec<usize> = b.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize).collect();
        [v[0], v[1], v[2], v[3]]
    }).collect()
}

/// `(len(text)-1, text.count('1'), index, text[:index].count('1'), text[:index].count('/'), text[index])`.
pub type SlotKey = (usize, usize, usize, usize, usize, char);

/// The keyword options of `LargeHudReader.speed`.
#[derive(Clone, Debug)]
pub struct SpeedOptions {
    pub minimum_brightness: u8,
    pub raster_error: f64,
    pub one_variants: Vec<(usize, Mask)>,
    pub digit_variants: Vec<(String, usize, Mask)>,
}

impl Default for SpeedOptions {
    fn default() -> Self {
        SpeedOptions { minimum_brightness: 160, raster_error: 0.02, one_variants: Vec::new(), digit_variants: Vec::new() }
    }
}

fn mean_min(glyph: &Mask, templates: &[Mask]) -> f64 {
    let n = normalized(glyph);
    templates.iter().map(|t| n.mismatch(t)).fold(f64::INFINITY, f64::min)
}

pub struct LargeHudReader {
    pub data: Value,
    pub title: Mask,
    pub bank: BTreeMap<String, Vec<Mask>>,
    pub hull_bank: BTreeMap<String, Vec<(usize, Mask)>>,
    pub hp_complete_bank: BTreeMap<String, Vec<(usize, Mask)>>,
    pub hp_font_slots: HashMap<SlotKey, Vec<(usize, usize, usize, Mask)>>,
    distance_box: Box4,
    hp_box: Box4,
    hull_box: Box4,
    title_box: Box4,
    portrait_box: Box4,
    speed_text_box: Box4,
    distance_six: Mask,
    hp_six: Mask,
    speed_one: Mask,
    speed_complete_variants: Vec<(String, Mask)>,
    hp_three_digit_layout: Vec<[usize; 4]>,
    hp_complete_layouts: Vec<(Vec<[usize; 4]>, usize)>,
}

fn variant_bank(value: &Value) -> BTreeMap<String, Vec<(usize, Mask)>> {
    value.as_object().unwrap().iter().map(|(digit, variants)| {
        (digit.clone(), variants.as_array().unwrap().iter()
            .map(|v| (v["top"].as_u64().unwrap() as usize, Mask::from_json_rows(&v["rows"]))).collect())
    }).collect()
}

impl Default for LargeHudReader {
    fn default() -> Self {
        Self::new()
    }
}

impl LargeHudReader {
    pub fn new() -> Self {
        let path = crate::hud_reader::root().join("largehud-calibration.json");
        let data: Value = serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap();
        let bank = data["digits"].as_object().unwrap().iter()
            .map(|(k, v)| (k.clone(), v.as_array().unwrap().iter().map(Mask::from_json).collect())).collect();
        let hull_bank = variant_bank(&data["hull_digits"]);
        let mut hp_complete_bank = hull_bank.clone();
        for (digit, variants) in variant_bank(&data["target_hp_complete_digits"]) {
            hp_complete_bank.entry(digit).or_default().extend(variants);
        }
        let mut reader = LargeHudReader {
            title: Mask::from_json(&data["asteroid_title"]),
            bank,
            hull_bank,
            hp_complete_bank,
            hp_font_slots: HashMap::new(),
            distance_box: box4(&data["distance_box"]),
            hp_box: box4(&data["hp_box"]),
            hull_box: box4(&data["hull_box"]),
            title_box: box4(&data["title_box"]),
            portrait_box: box4(&data["portrait_box"]),
            speed_text_box: box4(&data["speed_text_box"]),
            distance_six: Mask::from_json(&data["distance_six"]),
            hp_six: Mask::from_json(&data["hp_six"]),
            speed_one: Mask::from_json(&data["speed_one"]),
            speed_complete_variants: data.get("speed_complete_variants").and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), Mask::from_json(v))).collect()).unwrap_or_default(),
            hp_three_digit_layout: bounds_json(&data["hp_three_digit_layout"]["glyph_bounds"]),
            hp_complete_layouts: data["hp_complete_layouts"].as_array().unwrap().iter()
                .map(|l| (bounds_json(&l["glyph_bounds"]), l["current_digit_count"].as_u64().unwrap() as usize)).collect(),
            data,
        };
        reader.hp_font_slots = reader.build_hp_font_slots(&[]);
        reader
    }

    pub fn box_named(&self, name: &str) -> Box4 {
        box4(&self.data[name])
    }

    pub fn number(&self, glyphs: &[Piece], field: &str) -> Read<i64> {
        let mut text = String::new();
        let mut confidence = 1.0f64;
        for (_, _, top, g) in glyphs {
            if !(11..=12).contains(&g.height) || !(4..=14).contains(&g.width) {
                return (None, Some("incomplete_numeric_glyph"), 0.0);
            }
            let mut scores: Vec<(f64, &String)> = self.bank.iter().map(|(digit, bank)| (mean_min(g, bank), digit)).collect();
            scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (error, digit) = scores[0];
            if error > 0.20 || scores[1].0 - error < 0.035 {
                return (None, Some("ambiguous_numeric_glyph"), round_to(1.0 - error, 3));
            }
            // The live distance six extends one row above its neighbours: anchor its raster.
            if field == "distance" && digit == "6" {
                let expected = &self.distance_six;
                if *top != 3 || g.shape() != expected.shape() || g.mismatch(expected) > 0.10 {
                    return (None, Some("incomplete_numeric_glyph"), 0.0);
                }
            } else if field == "hp" && digit == "6" && g.height == 12 {
                let expected = &self.hp_six;
                if *top != 3 || g.shape() != expected.shape() || g.mismatch(expected) > 0.05 {
                    return (None, Some("incomplete_numeric_glyph"), 0.0);
                }
            } else if g.height != 11 {
                return (None, Some("incomplete_numeric_glyph"), 0.0);
            }
            text.push_str(digit);
            confidence = confidence.min(1.0 - error);
        }
        if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
            return (None, Some("invalid_numeric_text"), 0.0);
        }
        (Some(text.parse().unwrap()), None, round_to(confidence, 3))
    }

    pub fn distance(&self, image: &RgbImage) -> Read<i64> {
        let mut a = mask(image, self.distance_box, 160);
        // Row-15 ink touching no row-14 glyph ink is scenery.
        let touching = (0..a.width).any(|x| {
            a.get(15, x) && (x.saturating_sub(1)..(x + 2).min(a.width)).any(|xx| a.get(14, xx))
        });
        if !touching {
            a.fill(15, a.height, 0, a.width, false);
        }
        // A column-separated speck of 1-3 pixels is a star, not a digit.
        let gs: Vec<Piece> = pieces(&a).into_iter().filter(|p| p.3.count() > 3).collect();
        if !(1..=6).contains(&gs.len()) || a.rows(0, 2).any() || a.rows(a.height - 2, a.height).any()
            || a.columns(0, 2).any() || a.columns(a.width - 2, a.width).any() {
            return (None, Some("distance_geometry_incomplete"), 0.0);
        }
        if ((gs[0].0 + gs[gs.len() - 1].1) as f64 / 2.0 + self.distance_box.0 as f64 - 875.0).abs() > 2.0 {
            return (None, Some("distance_not_centered"), 0.0);
        }
        if gs.windows(2).any(|w| !(3..=8).contains(&(w[1].0 as i64 - w[0].1 as i64))) {
            return (None, Some("distance_spacing_invalid"), 0.0);
        }
        self.number(&gs, "distance")
    }

    /// Require the measured recentered three-digit ratio, not a lost digit.
    pub fn three_digit_hp_layout(&self, glyphs: &[Piece]) -> bool {
        bounds(glyphs) == self.hp_three_digit_layout
    }

    /// The matching complete layout's current digit count.
    pub fn complete_hp_layout(&self, glyphs: &[Piece]) -> Option<usize> {
        let b = bounds(glyphs);
        self.hp_complete_layouts.iter().find(|(layout, _)| *layout == b).map(|(_, count)| *count)
    }

    /// Select measured font phase by wide/narrow character counts.
    pub fn hp_font_slot_key(text: &str, index: usize) -> SlotKey {
        let chars: Vec<char> = text.chars().collect();
        let before = &chars[..index];
        (chars.len() - 1, chars.iter().filter(|&&c| c == '1').count(), index,
         before.iter().filter(|&&c| c == '1').count(), before.iter().filter(|&&c| c == '/').count(), chars[index])
    }

    /// Compose only complete measured glyphs; never learn from live OCR.
    pub fn build_hp_font_slots(&self, excluded_labels: &[&str]) -> HashMap<SlotKey, Vec<(usize, usize, usize, Mask)>> {
        let rasters: Vec<Mask> = self.data["hp_font_slot_rasters"].as_array().unwrap().iter().map(Mask::from_json_rows).collect();
        let mut slots: HashMap<SlotKey, Vec<(usize, usize, usize, Mask)>> = HashMap::new();
        for sample in self.data["hp_font_slot_samples"].as_array().unwrap() {
            let text = sample["label"].as_str().unwrap();
            if excluded_labels.contains(&text) {
                continue;
            }
            for (index, glyph) in sample["glyphs"].as_array().unwrap().iter().enumerate() {
                let v: Vec<usize> = glyph.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize).collect();
                let (left, right, top, raster) = (v[0], v[1], v[2], &rasters[v[3]]);
                let variants = slots.entry(Self::hp_font_slot_key(text, index)).or_default();
                if !variants.iter().any(|w| (left, right, top) == (w.0, w.1, w.2) && *raster == w.3) {
                    variants.push((left, right, top, raster.clone()));
                }
            }
        }
        slots
    }

    /// Return a candidate only when every font slot is already measured.
    pub fn hp_font_slot_context(&self, glyphs: &[Piece]) -> Option<String> {
        let count = glyphs.len() as i64 - 5;
        if !(1..=4).contains(&count) {
            return None;
        }
        let count = count as usize;
        let (current, reason, _) = self.complete_number(&glyphs[..glyphs.len() - 5], count, "current_hp",
            Some(&self.hp_complete_bank), count == 1, 0.02);
        let (maximum, maximum_reason, _) = self.complete_number(&glyphs[glyphs.len() - 4..], 4, "target_max_hp",
            Some(&self.hp_complete_bank), false, 0.02);
        if reason.is_some() || maximum_reason.is_some() || current.unwrap() > maximum.unwrap() {
            return None;
        }
        let text = format!("{}/{}", current.unwrap(), maximum.unwrap());
        if (0..glyphs.len()).any(|index| !self.hp_font_slots.contains_key(&Self::hp_font_slot_key(&text, index))) {
            return None;
        }
        Some(text)
    }

    /// Require every complete measured slot in this whole ratio's phase.
    pub fn compositional_hp_layout(&self, glyphs: &[Piece]) -> Option<usize> {
        let text = self.hp_font_slot_context(glyphs)?;
        for (index, (left, right, top, glyph)) in glyphs.iter().enumerate() {
            let variants = &self.hp_font_slots[&Self::hp_font_slot_key(&text, index)];
            if !variants.iter().any(|v| (*left, *right, *top) == (v.0, v.1, v.2) && glyph.shape() == v.3.shape() && glyph.mismatch(&v.3) <= 0.02) {
                return None;
            }
        }
        Some(glyphs.len() - 5)
    }

    fn slash_ok(slash: &Mask, top: usize, range: usize) -> bool {
        let (ys, xs) = slash.where_();
        top == 3 && slash.shape() == (12, 7) && slash.get(0, 6) && slash.get(11, 0)
            && (11..=range).contains(&ys.len())
            && ys.iter().zip(&xs).map(|(&y, &x)| (x as f64 / 6.0 + y as f64 / 11.0 - 1.0).abs()).fold(f64::NEG_INFINITY, f64::max) <= 0.20
    }

    pub fn maximum_hp(&self, image: &RgbImage) -> Read<i64> {
        let gs = pieces(&mask(image, self.hp_box, 160));
        if !(6..=9).contains(&gs.len()) {
            return (None, Some("invalid_target_hp_format"), 0.0);
        }
        let (left, right, top, slash) = &gs[gs.len() - 5];
        // A measured narrow one on the maximum side recenters this complete label by 5px.
        let narrow_one_layout = (*left, *right) == (77, 84) && gs.len() == 9
            && gs[gs.len() - 4..].iter().any(|(_, _, t, glyph)| *t == 4 && glyph.shape() == (11, 4) && mean_min(glyph, &self.bank["1"]) <= 0.02)
            && ((gs[0].0 + gs[gs.len() - 1].1) as f64 / 2.0 - 76.0).abs() <= 0.5;
        let three_digit_layout = self.three_digit_hp_layout(&gs);
        let composed_layout = self.compositional_hp_layout(&gs);
        if composed_layout.is_none() && self.hp_font_slot_context(&gs).is_some() {
            return (None, Some("target_hp_slot_geometry_incomplete"), 0.0);
        }
        let complete_layout = self.complete_hp_layout(&gs).or(composed_layout);
        if ((*left, *right) != (72, 79) && !narrow_one_layout && !three_digit_layout && complete_layout.is_none())
            || !Self::slash_ok(slash, *top, 18) {
            return (None, Some("invalid_target_hp_separator"), 0.0);
        }
        let maximum = &gs[gs.len() - 4..];
        if complete_layout.is_some() {
            return self.complete_number(maximum, 4, "target_max_hp", Some(&self.hp_complete_bank), false, 0.02);
        }
        if three_digit_layout {
            return self.complete_number(maximum, 4, "target_max_hp", None, false, 0.02);
        }
        self.complete_number(maximum, 4, "target_max_hp", Some(&self.hp_complete_bank), false, 0.02)
    }

    /// Read complete target HP with measured centered-ratio layouts.
    pub fn current_hp(&self, image: &RgbImage, maximum_hp: Option<i64>) -> Read<i64> {
        let Some(maximum_hp) = maximum_hp else {
            return (None, Some("maximum_hp_context_unverified"), 0.0);
        };
        let gs = pieces(&mask(image, self.hp_box, 160));
        let composed_layout = self.compositional_hp_layout(&gs);
        if composed_layout.is_none() && self.hp_font_slot_context(&gs).is_some() {
            return (None, Some("target_hp_slot_geometry_incomplete"), 0.0);
        }
        let complete_layout = self.complete_hp_layout(&gs).or(composed_layout);
        if let Some(count) = complete_layout {
            let (value, reason, confidence) = self.complete_number(&gs[..gs.len().saturating_sub(5)], count, "current_hp",
                Some(&self.hp_complete_bank), count == 1, 0.02);
            if reason.is_some() {
                return (None, reason, confidence);
            }
            if value.unwrap() > maximum_hp {
                return (None, Some("current_hp_exceeds_maximum"), confidence);
            }
            return (value, None, confidence);
        }
        if self.three_digit_hp_layout(&gs) {
            let (value, reason, confidence) = self.complete_number(&gs[..3], 3, "current_hp", None, false, 0.02);
            if reason.is_some() {
                return (None, reason, confidence);
            }
            if value.unwrap() > maximum_hp {
                return (None, Some("current_hp_exceeds_maximum"), confidence);
            }
            return (value, None, confidence);
        }
        if gs.len() != 9 {
            return (None, Some("unvalidated_current_hp_digit_count"), 0.0);
        }
        let (current, separator) = (&gs[..4], &gs[gs.len() - 5]);
        let four = |p: &Piece| p.2 == 4 && p.3.shape() == (11, 14) && mean_min(&p.3, &self.bank["4"]) <= 0.02;
        let leading_one_pixel_four = current[0].0 == 1 && four(&current[0]);
        let gap = separator.0 as i64 - current[3].1 as i64;
        let trailing_six_pixel_four = gap == 6 && four(&current[3]);
        if (current[0].0 < 2 && !leading_one_pixel_four)
            || (!(7..=8).contains(&gap) && !trailing_six_pixel_four)
            || current.windows(2).any(|w| !(2..=8).contains(&(w[1].0 as i64 - w[0].1 as i64)))
            || current.iter().any(|(_, _, top, glyph)| !((*top == 4 && glyph.height == 11) || (*top == 3 && glyph.height == 12))) {
            return (None, Some("current_hp_geometry_incomplete"), 0.0);
        }
        let (value, reason, confidence) = self.complete_number(current, 4, "current_hp", Some(&self.hp_complete_bank), false, 0.02);
        if let Some(reason) = reason {
            // Python: 'current_hp_' + reason.
            return (None, Some(leak(format!("current_hp_{reason}"))), confidence);
        }
        if value.unwrap() > maximum_hp {
            return (None, Some("current_hp_exceeds_maximum"), confidence);
        }
        (value, None, confidence)
    }

    pub fn speed(&self, image: &RgbImage, options: &SpeedOptions) -> Read<f64> {
        // The box moved a pixel either way is read too (live 2026-12-08 resize); every other check stays.
        let (left, top, right, bottom) = self.speed_text_box;
        let mut first = None;
        for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let read = self.speed_in(image, (left + dx, top + dy, right + dx, bottom + dy), options);
            if read.1.is_none() {
                return read;
            }
            let reason = read.1;
            if first.is_none() {
                first = Some(read.clone());
            }
            if !matches!(reason, Some("clipped_or_shifted_speed" | "speed_not_anchored")) {
                return read;
            }
        }
        first.unwrap()
    }

    fn speed_in(&self, image: &RgbImage, b: Box4, options: &SpeedOptions) -> Read<f64> {
        let mut a = mask(image, b, options.minimum_brightness);
        // A native star wholly within the two-pixel margin is cleared.
        for (left, right, _, _) in pieces(&a) {
            if right <= 2 {
                a.fill(0, a.height, left, right, false);
            }
        }
        if a.rows(0, 4).any() || a.rows(25, a.height).any() || a.columns(0, 2).any() || a.columns(a.width - 2, a.width).any() {
            return (None, Some("clipped_or_shifted_speed"), 0.0);
        }
        let gs = pieces(&a);
        if gs.is_empty() || !(gs[0].0 == 2 || gs[0].0 == 4) {
            return (None, Some("speed_not_anchored"), 0.0);
        }
        let patterns: [(&str, &str); 10] = [
            ("1110111", "0"), ("0010010", "1"), ("1011101", "2"), ("1011011", "3"), ("0111010", "4"),
            ("1101011", "5"), ("1101111", "6"), ("1010010", "7"), ("1111111", "8"), ("1111011", "9"),
        ];
        let regions = [(4, 0, 9, 3), (0, 4, 3, 8), (10, 4, 13, 8), (4, 9, 9, 12), (0, 13, 3, 17), (10, 13, 13, 17), (4, 18, 9, 21)];
        let mut digits: Vec<String> = Vec::new();
        let mut dot: Option<usize> = None;
        let mut previous_end: Option<usize> = None;
        let mut confidence = 1.0f64;
        let spaced = |left: usize, previous: Option<usize>| previous.is_some_and(|p| (3..=7).contains(&(left as i64 - p as i64)));
        for (left, right, top, g) in &gs {
            if g.shape() == (3, 3) {
                if *top != 22 || !g.all() || dot.is_some() || !spaced(*left, previous_end) {
                    return (None, Some("invalid_speed_decimal"), 0.0);
                }
                dot = Some(digits.len());
                previous_end = Some(*right);
                continue;
            }
            if previous_end.is_some() && !spaced(*left, previous_end) {
                return (None, Some("invalid_speed_spacing"), 0.0);
            }
            previous_end = Some(*right);
            let measured: Vec<(f64, &String)> = options.digit_variants.iter()
                .filter(|(_, variant_top, variant)| top == variant_top && g.shape() == variant.shape())
                .map(|(digit, _, variant)| (g.mismatch(variant), digit)).collect();
            let measured_digits: std::collections::BTreeSet<&String> = measured.iter().filter(|(e, _)| *e <= 0.02).map(|(_, d)| *d).collect();
            if measured_digits.len() > 1 {
                return (None, Some("ambiguous_speed_variant"), 0.0);
            }
            if !measured_digits.is_empty() {
                let best = measured.iter().min_by(|a, b| a.partial_cmp(b).unwrap()).unwrap();
                digits.push(best.1.clone());
                confidence = confidence.min(1.0 - best.0);
                continue;
            }
            if right - left < 10 {
                let expected = &self.speed_one;
                if *top != 4 || g.shape() != expected.shape() || g.mismatch(expected) > 0.05 {
                    if !options.one_variants.iter().any(|(variant_top, variant)| top == variant_top && g.shape() == variant.shape() && g.mismatch(variant) <= 0.02) {
                        return (None, Some("incomplete_speed_one"), 0.0);
                    }
                }
                digits.push("1".into());
                continue;
            }
            if *top == 4 && g.shape() == (21, 12) {
                let candidates: Vec<(f64, &String)> = self.speed_complete_variants.iter()
                    .filter(|(_, t)| t.shape() == g.shape()).map(|(digit, t)| (g.mismatch(t), digit)).collect();
                if let Some(best) = candidates.iter().min_by(|a, b| a.partial_cmp(b).unwrap())
                    && best.0 <= options.raster_error {
                    digits.push(best.1.clone());
                    confidence = confidence.min(1.0 - best.0);
                    continue;
                }
                return (None, Some("unverified_speed_raster"), 0.0);
            }
            if *top != 4 || g.shape() != (21, 13) {
                return (None, Some("incomplete_speed_glyph"), 0.0);
            }
            let fractions: Vec<f64> = regions.iter().map(|&(x0, y0, x1, y1)| g.slice(y0, y1, x0, x1).mean()).collect();
            if fractions.iter().any(|&f| 0.20 < f && f < 0.55) {
                return (None, Some("ambiguous_speed_segment"), 0.0);
            }
            let key: String = fractions.iter().map(|&f| if f >= 0.55 { '1' } else { '0' }).collect();
            let Some((_, digit)) = patterns.iter().find(|(k, _)| *k == key) else {
                return (None, Some("invalid_speed_segments"), 0.0);
            };
            digits.push(digit.to_string());
            confidence = confidence.min(fractions.iter().map(|&f| f.max(1.0 - f)).fold(f64::INFINITY, f64::min));
        }
        let Some(dot) = dot.filter(|d| (1..=2).contains(d) && digits.len() == d + 1) else {
            return (None, Some("missing_or_invalid_speed_decimal"), 0.0);
        };
        let value: f64 = format!("{}.{}", digits[..dot].concat(), digits[digits.len() - 1]).parse().unwrap();
        if value > 44.0 || (dot == 2 && digits[0] == "0") {
            return (None, Some("speed_out_of_range"), 0.0);
        }
        (Some(value), None, round_to(confidence, 3))
    }

    /// Match measured shared HUD font rasters without resizing glyphs.
    /// Python's defaults: `digit_count=4, field='hull', bank=None (hull_bank), allow_zero=False, max_error=.02`.
    pub fn complete_number(&self, glyphs: &[Piece], digit_count: usize, field: &str,
                           bank: Option<&BTreeMap<String, Vec<(usize, Mask)>>>, allow_zero: bool, max_error: f64) -> Read<i64> {
        let bank = bank.unwrap_or(&self.hull_bank);
        let mut text = String::new();
        let mut confidence = 1.0f64;
        for (_, _, top, glyph) in glyphs {
            let mut by_digit: BTreeMap<&String, f64> = BTreeMap::new();
            for (digit, variants) in bank {
                for (expected_top, expected) in variants {
                    if top == expected_top && glyph.shape() == expected.shape() {
                        let error = glyph.mismatch(expected);
                        let entry = by_digit.entry(digit).or_insert(f64::INFINITY);
                        *entry = entry.min(error);
                    }
                }
            }
            let mut ranked: Vec<(f64, &String)> = by_digit.into_iter().map(|(d, e)| (e, d)).collect();
            ranked.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if ranked.is_empty() || ranked[0].0 > max_error || (ranked.len() > 1 && ranked[1].0 - ranked[0].0 < 0.035) {
                return (None, Some(leak(format!("incomplete_or_ambiguous_{field}_glyph"))), 0.0);
            }
            text.push_str(ranked[0].1);
            confidence = confidence.min(1.0 - ranked[0].0);
        }
        if text.chars().count() != digit_count || (text.starts_with('0') && !(allow_zero && text == "0")) {
            return (None, Some(leak(format!("unvalidated_{field}_digit_count"))), 0.0);
        }
        (Some(text.parse().unwrap()), None, round_to(confidence, 3))
    }

    /// The measured player hull ratio: (current, maximum, reason, confidence, maximum confidence).
    pub fn hull(&self, image: &RgbImage) -> (Option<i64>, Option<i64>, Option<&'static str>, f64, f64) {
        // Read MARGIN wider each side than the calibrated box: a leading 4 reaches its edge and
        // was rejected as clipped (live 2026-12-15, hull 4128-4962 of 5005 read as nothing after
        // every hit, the guard went blind and a retreat never moved). The centre rule is the box's.
        const MARGIN: i64 = 4;
        let b = self.hull_box;
        let a = mask(image, (b.0 - MARGIN, b.1, b.2 + MARGIN, b.3), 160);
        let gs = pieces(&a);
        let rejected = (None, None, Some("hull_ratio_geometry_incomplete"), 0.0, 0.0);
        if gs.len() != 9 || a.rows(0, 2).any() || a.rows(a.height - 2, a.height).any()
            || a.columns(0, 2).any() || a.columns(a.width - 2, a.width).any()
            || ((gs[0].0 + gs[8].1) as f64 / 2.0 - 75.5 - MARGIN as f64).abs() > 0.5 {
            return rejected;
        }
        let (current, separator, maximum) = (&gs[..4], &gs[4], &gs[5..]);
        let (left, right, top, slash) = separator;
        let gap = |a: usize, b: usize| b as i64 - a as i64;
        // The ratio is centred, so narrow 1s move the slash.
        if right - left != 7 || !Self::slash_ok(slash, *top, 18)
            || !(6..=8).contains(&gap(current[3].1, *left))
            || !(6..=8).contains(&gap(*right, maximum[0].0))
            || [current, maximum].iter().any(|group| group.windows(2).any(|w| !(3..=6).contains(&gap(w[0].1, w[1].0)))) {
            return rejected;
        }
        // The bar's fill edge under a digit shifts a few edge pixels; the gap still rules.
        let (value, reason, confidence) = self.complete_number(current, 4, "hull", None, false, 0.04);
        let (limit, limit_reason, limit_confidence) = self.complete_number(maximum, 4, "hull", None, false, 0.04);
        if reason.is_some() || limit_reason.is_some() {
            return (None, None, reason.or(limit_reason), 0.0, 0.0);
        }
        if value.unwrap() > limit.unwrap() {
            return (None, None, Some("hull_current_exceeds_maximum"), 0.0, 0.0);
        }
        (value, limit, None, confidence, limit_confidence)
    }

    pub fn read(&self, image: &RgbImage, captured_at: Option<f64>) -> Map<String, Value> {
        let mut result = Map::new();
        result.insert("calibration_profile".into(), json!(PROFILE));
        result.insert("calibrated_size".into(), json!([2560, 1440]));
        result.insert("distance".into(), Value::Null);
        result.insert("speed".into(), Value::Null);
        result.insert("valid".into(), json!(false));
        result.insert("reasons".into(), json!([]));
        result.insert("calibration_validation".into(), json!("stationary_development; motion_unvalidated"));
        if image.dimensions() != (2560, 1440) {
            result.insert("reasons".into(), json!(["layout_size_mismatch"]));
            return result;
        }
        let (distance, de, dc) = self.distance(image);
        let (speed, se, sc) = self.speed(image, &SpeedOptions::default());
        let title = mask(image, self.title_box, 160);
        // A lone star pixel between letters is not a ninth letter.
        let letters = pieces(&title).into_iter().filter(|p| p.3.count() > 3).count();
        let asteroid = title.shape() == self.title.shape() && title.mismatch(&self.title) < 0.13 && letters == 8;
        let (hp, he, hc) = if asteroid { self.maximum_hp(image) } else { (None, None, 0.0) };
        let (current_hp, current_reason, current_confidence) = if asteroid { self.current_hp(image, hp) } else { (None, None, 0.0) };
        let (hull_current, hull_max, hull_reason, hull_confidence, hull_max_confidence) = self.hull(image);
        let p = self.portrait_box;
        let portrait = pil::gray_resized(&pil::crop(image, p.0, p.1, p.2, p.3), 12, 12);
        let reasons: Vec<&str> = [de, se, he, current_reason, hull_reason, if asteroid { None } else { Some("asteroid_title_not_verified") }]
            .into_iter().flatten().collect();
        let mut uncertainty = Map::new();
        for (name, reason) in [("distance", de), ("speed", se), ("target_max_hp", he), ("target_current_hp", current_reason),
                               ("hull_current", hull_reason), ("hull_max", hull_reason)] {
            if let Some(reason) = reason {
                uncertainty.insert(name.into(), json!({"reason": reason}));
            }
        }
        result.insert("distance".into(), json!(distance));
        result.insert("speed".into(), speed.map_or(Value::Null, float));
        result.insert("distance_confidence".into(), float(dc));
        result.insert("speed_confidence".into(), float(sc));
        result.insert("asteroid_selected".into(), json!(asteroid));
        result.insert("target_max_hp".into(), json!(hp));
        result.insert("target_hp_confidence".into(), float(hc));
        result.insert("target_current_hp".into(), json!(current_hp));
        result.insert("target_current_hp_confidence".into(), float(current_confidence));
        result.insert("hull_current".into(), json!(hull_current));
        result.insert("hull_max".into(), json!(hull_max));
        result.insert("hull_current_confidence".into(), float(hull_confidence));
        result.insert("hull_max_confidence".into(), float(hull_max_confidence));
        result.insert("target_identity".into(), hp.map_or(Value::Null, |h| json!(format!("asteroid:hp:{h}"))));
        result.insert("target_portrait".into(),
            if asteroid { json!(portrait.data.iter().map(|v| v / 32).collect::<Vec<u8>>()) } else { Value::Null });
        result.insert("reasons".into(), json!(reasons));
        result.insert("ocr_uncertainty".into(), Value::Object(uncertainty));
        result.insert("valid".into(), json!(reasons.is_empty()));
        result.insert("captured_at".into(), float(captured_at.unwrap_or_else(wall_time)));
        result
    }
}

/// Reasons built from a field name, as `&'static str` like every other reason. The set is
/// small and fixed (a few field names), so each distinct string is interned once.
pub fn leak(text: String) -> &'static str {
    use std::sync::Mutex;
    static INTERNED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut interned = INTERNED.lock().unwrap();
    if let Some(found) = interned.iter().find(|s| **s == text) {
        return found;
    }
    let leaked: &'static str = Box::leak(text.into_boxed_str());
    interned.push(leaked);
    leaked
}
