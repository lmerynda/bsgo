//! Display-only native ship instruments, independent of mining action gates (`ship_telemetry.py`).
//!
//! The own-ship bars contain dim translucent separators and digits over colored
//! fills. Require a complete ratio, measured glyphs and agreement across brightness
//! thresholds. These readings never replace the calibrated fields used for input.
//!
//! Deviation: the reader shares its `LargeHudReader` through an `Arc` (Python held a reference).

use crate::hud_reader::Box4;
use crate::large_hud_reader::{LargeHudReader, Piece, SpeedOptions};
use crate::np::{Mask, runs};
use crate::pil;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// One measured own-ship display profile (`display_bar_profiles` entry).
#[derive(Clone, Debug)]
pub struct DisplayBarProfile {
    pub name: String,
    pub frame_size: (u32, u32),
    /// The profile's `boxes`, in file order.
    pub boxes: Vec<(String, Box4)>,
    pub bank: BTreeMap<String, Vec<Mask>>,
}

pub type Ratio = (Option<i64>, Option<i64>, Option<&'static str>);

fn rgb_mask(rgb: &RgbImage, threshold: u8) -> Mask {
    Mask::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| {
        let p = rgb.get_pixel(x as u32, y as u32).0;
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        lo >= threshold && hi - lo < 65
    })
}

fn edge_touched(mask: &Mask) -> bool {
    mask.rows(0, 2).any() || mask.rows(mask.height.saturating_sub(2), mask.height).any()
        || mask.columns(0, 2).any() || mask.columns(mask.width.saturating_sub(2), mask.width).any()
}

/// Column runs with their rows trimmed: (left, right, top, raster).
pub fn row_trimmed_pieces(a: &Mask) -> Vec<Piece> {
    crate::large_hud_reader::pieces(a)
}

pub struct ShipTelemetryReader {
    pub reader: Arc<LargeHudReader>,
    pub one_variants: Vec<(usize, Mask)>,
    pub digit_variants: Vec<(String, usize, Mask)>,
    pub display_bar_profiles: Vec<DisplayBarProfile>,
}

impl ShipTelemetryReader {
    pub fn new(reader: Arc<LargeHudReader>) -> Self {
        let path = crate::fixtures::repo_root().join("tools/offline-bot/bsgo_offline/ship-telemetry-calibration.json");
        let calibration: Value = serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap();
        let one_variants = calibration["speed_one_variants"].as_array().unwrap().iter()
            .map(|v| (v["top"].as_u64().unwrap() as usize, Mask::from_json_rows(&v["rows"]))).collect();
        let digit_variants = calibration.get("speed_digit_variants").and_then(Value::as_array).into_iter().flatten()
            .map(|v| (v["digit"].as_str().unwrap().to_string(), v["top"].as_u64().unwrap() as usize, Mask::from_json_rows(&v["rows"])))
            .collect();
        let display_bar_profiles = calibration.get("display_bar_profiles").and_then(Value::as_array).into_iter().flatten()
            .map(|p| DisplayBarProfile {
                name: p["name"].as_str().unwrap().into(),
                frame_size: (p["frame_size"][0].as_u64().unwrap() as u32, p["frame_size"][1].as_u64().unwrap() as u32),
                boxes: p["boxes"].as_object().unwrap().iter().map(|(name, b)| {
                    let v: Vec<i64> = b.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
                    (name.clone(), (v[0], v[1], v[2], v[3]))
                }).collect(),
                bank: p["glyphs"].as_object().unwrap().iter()
                    .map(|(c, variants)| (c.clone(), variants.as_array().unwrap().iter().map(Mask::from_json_rows).collect()))
                    .collect(),
            })
            .collect();
        ShipTelemetryReader { reader, one_variants, digit_variants, display_bar_profiles }
    }

    /// The speed options this reader passes to `LargeHudReader::speed` at `threshold`.
    pub fn speed_options(&self, threshold: u8) -> SpeedOptions {
        SpeedOptions { minimum_brightness: threshold, raster_error: 0.08,
                       one_variants: self.one_variants.clone(), digit_variants: self.digit_variants.clone() }
    }

    /// Read a complete measured ratio without resampling or partial digits.
    pub fn display_ratio(image: &RgbImage, b: Box4, bank: &BTreeMap<String, Vec<Mask>>) -> Ratio {
        let rgb = pil::crop(image, b.0, b.1, b.2, b.3);
        let mut readings: Vec<(i64, i64)> = Vec::new();
        for threshold in [100, 120, 140, 160, 180] {
            let mask = rgb_mask(&rgb, threshold);
            if edge_touched(&mask) {
                continue;
            }
            let column_runs = runs(&mask.any_columns());
            if !(3..=11).contains(&column_runs.len()) {
                continue;
            }
            let mut text = String::new();
            let mut bottoms = Vec::new();
            for &(left, right) in &column_runs {
                let rows = mask.columns(left, right).any_rows();
                let (top, bottom) = (rows.iter().position(|&v| v).unwrap(), rows.iter().rposition(|&v| v).unwrap());
                let glyph = mask.slice(top, bottom + 1, left, right);
                let mut scores: Vec<(f64, &String)> = bank.iter().map(|(c, variants)| {
                    (variants.iter().filter(|v| v.shape() == glyph.shape()).map(|v| glyph.mismatch(v)).fold(None, |m: Option<f64>, e| Some(m.map_or(e, |m| m.min(e)))).unwrap_or(1.0), c)
                }).collect();
                scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
                if scores[0].0 > 0.06 || scores[1].0 - scores[0].0 < 0.06 {
                    break;
                }
                text.push_str(scores[0].1);
                bottoms.push(bottom);
            }
            if text.chars().count() != column_runs.len() || text.matches('/').count() != 1
                || bottoms.iter().max().unwrap() - bottoms.iter().min().unwrap() > 1
                || ((column_runs[0].0 + column_runs[column_runs.len() - 1].1) as f64 / 2.0 - rgb.width() as f64 / 2.0).abs() > 5.0
                || column_runs.windows(2).any(|w| !(3..=12).contains(&(w[1].0 as i64 - w[0].1 as i64))) {
                continue;
            }
            let parts: Vec<&str> = text.split('/').collect();
            if parts.iter().any(|p| p.is_empty() || p.len() > 5 || (p.len() > 1 && p.starts_with('0'))) {
                continue;
            }
            let (current, maximum): (i64, i64) = (parts[0].parse().unwrap(), parts[1].parse().unwrap());
            if 0 <= current && current <= maximum && maximum > 0 {
                readings.push((current, maximum));
            }
        }
        if readings.len() >= 2 && readings.iter().collect::<BTreeSet<_>>().len() == 1 {
            return (Some(readings[0].0), Some(readings[0].1), None);
        }
        (None, None, Some("complete_display_ratio_not_verified"))
    }

    /// Explicit measured own-ship display profiles; never action telemetry.
    pub fn read_display_bars(&self, image: &RgbImage) -> Option<Map<String, Value>> {
        let profiles: Vec<&DisplayBarProfile> = self.display_bar_profiles.iter().filter(|p| p.frame_size == image.dimensions()).collect();
        if profiles.len() != 1 {
            return None;
        }
        let profile = profiles[0];
        let mut result = Map::new();
        result.insert("profile".into(), json!(profile.name));
        result.insert("display_only".into(), json!(true));
        result.insert("reasons".into(), json!({}));
        let boxes: Map<String, Value> = profile.boxes.iter().map(|(n, b)| (n.clone(), json!([b.0, b.1, b.2, b.3]))).collect();
        result.insert("boxes".into(), Value::Object(boxes));
        for (name, b) in &profile.boxes {
            let (current, maximum, reason) = Self::display_ratio(image, *b, &profile.bank);
            result.insert(format!("{name}_current"), json!(current));
            result.insert(format!("{name}_max"), json!(maximum));
            if let Some(reason) = reason {
                result["reasons"].as_object_mut().unwrap().insert(name.clone(), json!(reason));
            }
        }
        Some(result)
    }

    /// (value, confidence) of complete measured glyphs, or None.
    pub fn number(&self, glyphs: &[Piece]) -> Option<(i64, f64)> {
        if !(1..=5).contains(&glyphs.len()) {
            return None;
        }
        let mut text = String::new();
        let mut confidence = 1.0f64;
        for (_, _, top, glyph) in glyphs {
            let mut scores: BTreeMap<&String, f64> = BTreeMap::new();
            for (digit, variants) in &self.reader.hp_complete_bank {
                for (expected_top, expected) in variants {
                    if top == expected_top && glyph.shape() == expected.shape() {
                        let error = glyph.mismatch(expected);
                        let entry = scores.entry(digit).or_insert(1.0);
                        *entry = entry.min(error);
                    }
                }
            }
            let mut best: Vec<(f64, &String)> = scores.into_iter().map(|(d, e)| (e, d)).collect();
            best.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if best.is_empty() || best[0].0 > 0.04 || (best.len() > 1 && best[1].0 - best[0].0 < 0.06) {
                return None;
            }
            text.push_str(best[0].1);
            confidence = confidence.min(1.0 - best[0].0);
        }
        if text.len() > 1 && text.starts_with('0') {
            return None;
        }
        Some((text.parse().unwrap(), confidence))
    }

    /// Per-pixel channel mean (`rgb.astype(float).mean(2)`).
    pub fn light(rgb: &RgbImage) -> Vec<f64> {
        rgb.pixels().map(|p| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0).collect()
    }

    /// `np.linspace(6, 0, 12)`.
    pub fn slash_line() -> [f64; 12] {
        let step = -6.0 / 11.0;
        let mut out = [0.0; 12];
        for (i, v) in out.iter_mut().enumerate() {
            *v = i as f64 * step + 6.0;
        }
        out[11] = 0.0;
        out
    }

    /// The translucent slash at column `x`: contrast against the same row of the bar.
    pub fn separator(light: &[f64], width: usize, x: usize) -> bool {
        let line = Self::slash_line();
        for (row, expected) in (3..15).zip(line) {
            let at = |c: usize| light[row * width + c];
            let patch: Vec<f64> = (x..x + 7).map(at).collect();
            let mut sides = [at(x - 2), at(x - 1), at(x + 7), at(x + 8)];
            sides.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let baseline = (sides[1] + sides[2]) / 2.0;
            let maximum = patch.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let peak = patch.iter().position(|&v| v == maximum).unwrap();
            if maximum - baseline < 20.0 || (peak as f64 - expected).abs() > 0.65 {
                return false;
            }
        }
        true
    }

    pub fn ratio(&self, image: &RgbImage, b: Box4, thresholds: &[u8]) -> Ratio {
        // Column runs retain complete native glyphs, without resizing.
        let rgb = pil::crop(image, b.0, b.1, b.2, b.3);
        let light = Self::light(&rgb);
        let width = rgb.width() as usize;
        let mut candidates: Vec<(i64, i64)> = Vec::new();
        for x in 48..91 {
            if !Self::separator(&light, width, x) {
                continue;
            }
            for &threshold in thresholds {
                let mut a = rgb_mask(&rgb, threshold);
                a.fill(0, a.height, x, x + 7, false);
                if a.rows(0, 2).any() || a.rows(a.height - 2, a.height).any() {
                    continue;
                }
                let glyphs = row_trimmed_pieces(&a);
                let current: Vec<Piece> = glyphs.iter().filter(|g| g.1 <= x).cloned().collect();
                let maximum: Vec<Piece> = glyphs.iter().filter(|g| g.0 >= x + 7).cloned().collect();
                let gap = |a: usize, b: usize| b as i64 - a as i64;
                if current.len() + maximum.len() != glyphs.len() || current.is_empty() || maximum.is_empty()
                    || !(4..=12).contains(&gap(current[current.len() - 1].1, x))
                    || !(4..=12).contains(&gap(x + 7, maximum[0].0))
                    || ((current[0].0 + maximum[maximum.len() - 1].1) as f64 / 2.0 - 75.5).abs() > 3.0
                    || [&current, &maximum].iter().any(|group| group.windows(2).any(|w| !(2..=8).contains(&gap(w[0].1, w[1].0)))) {
                    continue;
                }
                if let (Some(first), Some(limit)) = (self.number(&current), self.number(&maximum))
                    && 0 <= first.0 && first.0 <= limit.0 && limit.0 > 0 {
                    candidates.push((first.0, limit.0));
                }
            }
        }
        let values: BTreeSet<&(i64, i64)> = candidates.iter().collect();
        if values.len() != 1 || candidates.len() < 2 {
            return (None, None, Some("complete_ratio_not_verified"));
        }
        let (current, maximum) = candidates[0];
        (Some(current), Some(maximum), None)
    }

    pub fn read(&self, image: &RgbImage) -> Map<String, Value> {
        let mut result = Map::new();
        result.insert("profile".into(), json!("native-ship-telemetry"));
        result.insert("display_only".into(), json!(true));
        for name in ["speed", "hull_current", "hull_max", "energy_current", "energy_max"] {
            result.insert(name.into(), Value::Null);
        }
        let mut reasons = Map::new();
        if image.dimensions() != (2560, 1440) {
            reasons.insert("layout".into(), json!("native_layout_required"));
            result.insert("reasons".into(), Value::Object(reasons));
            return result;
        }
        let hull = self.reader.box_named("hull_box");
        let energy = (hull.0, hull.1 + 24, hull.2, hull.3 + 24);
        for (name, b) in [("hull", hull), ("energy", energy)] {
            let (current, maximum, reason) = self.ratio(image, b, &[100, 120, 140, 160]);
            result.insert(format!("{name}_current"), json!(current));
            result.insert(format!("{name}_max"), json!(maximum));
            if let Some(reason) = reason {
                reasons.insert(name.into(), json!(reason));
            }
        }
        let valid: Vec<f64> = [80, 100, 110, 120, 140, 160].iter()
            .filter_map(|&t| self.reader.speed(image, &self.speed_options(t)).0).collect();
        if valid.len() >= 2 && valid.iter().all(|&v| v == valid[0]) {
            result.insert("speed".into(), crate::pyjson::float(valid[0]));
        } else {
            reasons.insert("speed".into(), json!("complete_speed_not_verified"));
        }
        result.insert("reasons".into(), Value::Object(reasons));
        result
    }
}
