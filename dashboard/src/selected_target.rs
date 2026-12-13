//! Read the selected-target card independently of optional asteroid automation
//! (`selected_target.py`).
//!
//! The measured native display profile is deliberately narrow. Other client sizes
//! are read at a measured HUD factor (hud_scale.rs) when one is given. Other
//! layouts and missing cards remain unknown; an unreadable card is never proof of
//! no selection.
//!
//! Deviations: the card is a JSON map in Python's key order; the ship reader always carries
//! its large-HUD reader (Python checked `getattr(ship_reader, 'reader')` and
//! `hasattr(large, 'hp_complete_bank')`, both always present).

use crate::hud_reader::{Box4, white};
use crate::hud_scale::ScaledCardReader;
use crate::large_hud_reader::{LargeHudReader, mask, pieces};
use crate::np::Mask;
use crate::ship_telemetry::{DisplayBarProfile, ShipTelemetryReader};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

pub const NATIVE_SIZE: (u32, u32) = (2560, 1440);
/// The shield bar sits one bar-pitch below the HP bar on the native target card.
pub const SHIELD_OFFSET: i64 = 24;

/// The ratio's thin '/' when it survives the mask: a narrow descending diagonal.
pub fn slash(glyph: &Mask) -> bool {
    let (height, width) = glyph.shape();
    if !((10..=13).contains(&height) && (5..=8).contains(&width) && glyph.get(0, width - 1) && glyph.get(height - 1, 0)) {
        return false;
    }
    let (ys, xs) = glyph.where_();
    let worst = ys.iter().zip(&xs)
        .map(|(&y, &x)| (x as f64 / (width - 1) as f64 + y as f64 / (height - 1) as f64 - 1.).abs())
        .fold(f64::NEG_INFINITY, f64::max);
    worst <= 0.25
}

/// Read 'current/max' on a native target-card bar from the HP font bank.
///
/// The thin slash does not survive the brightness mask (at most a speck), so
/// the two numbers are split at the one gap clearly wider than digit spacing.
/// At least two brightness thresholds must agree; anything else is unknown.
pub fn card_ratio(large: &LargeHudReader, image: &RgbImage, b: Box4) -> Option<(i64, i64)> {
    let mut readings: Vec<(i64, i64)> = Vec::new();
    'threshold: for threshold in [140, 160, 180] {
        let m = mask(image, b, threshold);
        let (h, w) = m.shape();
        if m.rows(0, 1).any() || m.rows(h.saturating_sub(1), h).any() || m.columns(0, 1).any() || m.columns(w.saturating_sub(1), w).any() {
            continue;
        }
        let mut digits: Vec<(usize, usize, String)> = Vec::new();
        let mut slashes: Vec<usize> = Vec::new();
        for (left, right, _, glyph) in pieces(&m) {
            if glyph.count() <= 3 {
                continue;
            }
            if slash(&glyph) {
                slashes.push(digits.len());
                continue;
            }
            let glyph = &glyph;
            let mut scores: Vec<(f64, &String)> = large.hp_complete_bank.iter()
                .flat_map(|(digit, variants)| variants.iter().filter(|(_, r)| r.shape() == glyph.shape()).map(move |(_, r)| (r.mismatch(glyph), digit)))
                .collect();
            scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if scores.is_empty() || scores[0].0 > 0.08
                || scores[1..].iter().any(|(score, digit)| score - scores[0].0 < 0.04 && *digit != scores[0].1) {
                continue 'threshold;
            }
            digits.push((left, right, scores[0].1.clone()));
        }
        if digits.len() < 2 || slashes.len() > 1 {
            continue;
        }
        let at = if let Some(&first) = slashes.first() {
            if first == 0 || first - 1 >= digits.len() - 1 {
                continue;
            }
            first - 1
        } else {
            let gaps: Vec<(i64, usize)> = digits.windows(2).enumerate().map(|(i, p)| (p[1].0 as i64 - p[0].1 as i64, i)).collect();
            let (widest, at) = *gaps.iter().max().unwrap();
            if gaps.iter().any(|&(gap, i)| i != at && gap > widest - 6) {
                continue;
            }
            at
        };
        let current: String = digits[..at + 1].iter().map(|d| d.2.as_str()).collect();
        let maximum: String = digits[at + 1..].iter().map(|d| d.2.as_str()).collect();
        if !(1..=6).contains(&current.len()) || !(1..=6).contains(&maximum.len())
            || (current.len() > 1 && current.starts_with('0')) || maximum.starts_with('0') {
            continue;
        }
        let (current, maximum): (i64, i64) = (current.parse().unwrap(), maximum.parse().unwrap());
        if current <= maximum {
            readings.push((current, maximum));
        }
    }
    (readings.len() >= 2 && readings.iter().collect::<BTreeSet<_>>().len() == 1).then(|| readings[0])
}

pub struct SelectedTargetReader {
    pub large: Arc<LargeHudReader>,
    pub profiles: Vec<DisplayBarProfile>,
    pub layout: Value,
    pub title: Mask,
    pub scaled: ScaledCardReader,
}

fn box4(value: &Value) -> Box4 {
    let v: Vec<i64> = value.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
    (v[0], v[1], v[2], v[3])
}

fn card(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn update(mut base: Map<String, Value>, pairs: &[(&str, Value)]) -> Map<String, Value> {
    for (k, v) in pairs {
        base.insert(k.to_string(), v.clone());
    }
    base
}

impl SelectedTargetReader {
    pub fn new(ship_reader: &ShipTelemetryReader) -> Self {
        let path = crate::fixtures::repo_root().join("tools/offline-bot/bsgo_offline/selected-target-calibration.json");
        let layout: Value = serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap();
        let title = Mask::from_json_rows(&layout["asteroid_title"]);
        SelectedTargetReader { large: ship_reader.reader.clone(), profiles: ship_reader.display_bar_profiles.clone(), layout, title,
                               scaled: ScaledCardReader::default() }
    }

    /// The card's range: one reading agreed by two or more brightness thresholds, or None.
    pub fn distance(image: &RgbImage, b: Box4, bank: &std::collections::BTreeMap<String, Vec<Mask>>) -> Option<i64> {
        let mut readings: Vec<i64> = Vec::new();
        for threshold in [120, 140, 160, 180] {
            let m = white(image, b, threshold);
            let (h, w) = m.shape();
            if m.rows(0, 2).any() || m.rows(h.saturating_sub(2), h).any() || m.columns(0, 2).any() || m.columns(w.saturating_sub(2), w).any() {
                continue;
            }
            let runs = crate::np::runs(&m.any_columns());
            if !(1..=5).contains(&runs.len()) {
                continue;
            }
            let (mut text, mut bottoms) = (String::new(), Vec::new());
            for &(left, right) in &runs {
                let part = m.columns(left, right);
                let (ys, _) = part.where_();
                let (top, bottom) = (*ys.iter().min().unwrap(), *ys.iter().max().unwrap());
                let glyph = m.slice(top, bottom + 1, left, right);
                let mut scores: Vec<(f64, &String)> = bank.iter().filter(|(c, _)| c.chars().all(|c| c.is_ascii_digit()) && !c.is_empty())
                    .map(|(c, variants)| (variants.iter().filter(|v| v.shape() == glyph.shape()).map(|v| glyph.mismatch(v))
                        .fold(None, |m: Option<f64>, e| Some(m.map_or(e, |m| m.min(e)))).unwrap_or(1.), c))
                    .collect();
                scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
                if scores[0].0 > 0.06 || scores[1].0 - scores[0].0 < 0.06 {
                    break;
                }
                text.push_str(scores[0].1);
                bottoms.push(bottom);
            }
            if text.chars().count() == runs.len() && bottoms.iter().max().unwrap() - bottoms.iter().min().unwrap() <= 1
                && ((runs[0].0 + runs[runs.len() - 1].1) as f64 / 2. - w as f64 / 2.).abs() <= 5.
                && runs.windows(2).all(|p| (3..=12).contains(&(p[1].0 as i64 - p[0].1 as i64)))
                && (text.len() == 1 || !text.starts_with('0')) {
                readings.push(text.parse().unwrap());
            }
        }
        (readings.len() >= 2 && readings.iter().collect::<BTreeSet<_>>().len() == 1).then(|| readings[0])
    }

    /// Native 2560 card: HP and shield ratios, range, and the asteroid title.
    ///
    /// Presence needs a readable range or HP; an unreadable card stays unknown.
    pub fn read_native(&self, image: &RgbImage) -> Map<String, Value> {
        let large = &self.large;
        let result = card(&[("present", Value::Null), ("kind", Value::Null), ("current_hp", Value::Null), ("max_hp", Value::Null),
                            ("shield_current", Value::Null), ("shield_max", Value::Null), ("distance", Value::Null),
                            ("reason", json!("selected_target_card_unverified")), ("display_only", json!(true)),
                            ("profile", json!("native-2560-target-card"))]);
        let hp_box = large.box_named("hp_box");
        let hp = card_ratio(large, image, hp_box);
        let shield = card_ratio(large, image, (hp_box.0, hp_box.1 + SHIELD_OFFSET, hp_box.2, hp_box.3 + SHIELD_OFFSET));
        let distance = large.distance(image).0;
        if hp.is_none() && distance.is_none() {
            return result;
        }
        let m = mask(image, large.box_named("title_box"), 160);
        let letters = pieces(&m).into_iter().filter(|p| p.3.count() > 3).count();
        // The same ASTEROID title test the large-HUD reader applies.
        let title = m.shape() == large.title.shape() && m.mismatch(&large.title) < 0.13 && letters == 8;
        update(result, &[("present", json!(true)), ("kind", if title { json!("asteroid") } else { Value::Null }),
                         ("current_hp", json!(hp.map(|h| h.0))), ("max_hp", json!(hp.map(|h| h.1))),
                         ("shield_current", json!(shield.map(|s| s.0))), ("shield_max", json!(shield.map(|s| s.1))),
                         ("distance", json!(distance)), ("reason", Value::Null)])
    }

    /// `scale`: the confirmed HUD factor, used where no profile measured this size.
    pub fn read(&self, image: &RgbImage, scale: Option<f64>) -> Map<String, Value> {
        let result = card(&[("present", Value::Null), ("kind", Value::Null), ("current_hp", Value::Null), ("max_hp", Value::Null),
                            ("distance", Value::Null), ("reason", json!("target_layout_unverified")), ("display_only", json!(true))]);
        // A measured factor other than 1 means the native boxes miss this HUD.
        if scale.is_none_or(|s| s == 1.) && image.dimensions() == NATIVE_SIZE {
            return self.read_native(image);
        }
        let profiles: Vec<&DisplayBarProfile> = self.profiles.iter().filter(|p| p.frame_size == image.dimensions()).collect();
        let size = &self.layout["frame_size"];
        if image.dimensions() != (size[0].as_u64().unwrap() as u32, size[1].as_u64().unwrap() as u32) || profiles.len() != 1 {
            if let Some(scale) = scale {
                return self.scaled.read(image, scale);
            }
            return result;
        }
        let bank = &profiles[0].bank;
        let (current, maximum, reason) = ShipTelemetryReader::display_ratio(image, box4(&self.layout["hp_box"]), bank);
        if reason.is_some() {
            return update(result, &[("reason", json!("selected_target_card_unverified"))]);
        }
        // Complete HP at the measured selected-card location establishes presence.
        // This is neither an asteroid identity nor permission to interact with it.
        let title = white(image, box4(&self.layout["title_box"]), 160);
        let asteroid = title.mismatch(&self.title) <= 0.02
            && title.and(&self.title).count() as f64 / self.title.count().max(1) as f64 >= 0.95;
        update(result, &[("present", json!(true)), ("kind", if asteroid { json!("asteroid") } else { Value::Null }),
                         ("current_hp", json!(current)), ("max_hp", json!(maximum)),
                         ("distance", json!(Self::distance(image, box4(&self.layout["distance_box"]), bank))),
                         ("reason", Value::Null), ("profile", self.layout["name"].clone())])
    }
}
