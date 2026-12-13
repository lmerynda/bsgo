//! Read-only HUD registration using measured anchors and existing font guards (`hud_calibration.py`).
//!
//! Registration locates regions; it never learns numeric labels from its own OCR,
//! changes a font bank, or authorizes input at a previously unvalidated size.
//!
//! Deviation: the calibrator's capture context is any `PartialEq + Clone` type.

use crate::hud_reader::Box4;
use crate::hud_regions::unique_boxes;
use crate::large_hud_reader::{LargeHudReader, SpeedOptions};
use crate::np::Mask;
use crate::pil::{self, Filter};
use crate::pyjson::{round_int, round_to};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub fn white(image: &RgbImage) -> Mask {
    crate::hud_reader::white(image, (0, 0, image.width() as i64, image.height() as i64), 160)
}

/// Bound candidate work before checking complete positive/negative rasters.
pub fn find_template(area: &Mask, template: &Mask, limit: usize) -> Vec<(i64, i64)> {
    let (height, width) = template.shape();
    if area.height < height || area.width < width {
        return Vec::new();
    }
    let shape = (area.height - height + 1, area.width - width + 1);
    if shape.0 == 0 || shape.1 == 0 {
        return Vec::new();
    }
    let (py, px) = template.where_();
    let (ny, nx) = template.not().where_();
    let mut hits = vec![0u8; shape.0 * shape.1];
    let mut misses = vec![0u8; shape.0 * shape.1];
    for (ys, xs, scores, invert) in [(&py, &px, &mut hits, false), (&ny, &nx, &mut misses, true)] {
        for index in 0..8 {
            let i = index * ys.len() / 8;
            let (y, x) = (ys[i], xs[i]);
            for yy in 0..shape.0 {
                for xx in 0..shape.1 {
                    scores[yy * shape.1 + xx] += (area.get(y + yy, x + xx) != invert) as u8;
                }
            }
        }
    }
    let candidates: Vec<(usize, usize)> = (0..shape.0 * shape.1)
        .filter(|&i| hits[i] >= 7 && misses[i] >= 7).map(|i| (i / shape.1, i % shape.1)).collect();
    if candidates.len() > limit {
        return Vec::new();
    }
    let ink = template.count() as f64;
    let mut found = Vec::new();
    for (y, x) in candidates {
        let patch = area.slice(y, y + height, x, x + width);
        let common = patch.and(template).count() as f64;
        if common / ink >= 0.95 && common / (patch.count().max(1) as f64) >= 0.92 {
            found.push((x as i64, y as i64));
        }
    }
    found
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudRegistration {
    pub scale: f64,
    /// (name, box), sorted by name.
    pub boxes: Vec<(String, Box4)>,
}

impl HudRegistration {
    pub fn mapping(&self) -> Vec<(String, Box4)> {
        self.boxes.clone()
    }

    pub fn get(&self, name: &str) -> Option<Box4> {
        self.boxes.iter().find(|(n, _)| n == name).map(|(_, b)| *b)
    }

    pub fn compatible(&self, other: Option<&HudRegistration>) -> bool {
        let Some(other) = other else { return false };
        self.scale == other.scale && self.boxes.iter().all(|(name, b)| {
            let o = other.get(name).expect("same box names");
            [(b.0 - o.0).abs(), (b.1 - o.1).abs(), (b.2 - o.2).abs(), (b.3 - o.3).abs()].into_iter().max().unwrap() <= 2
        })
    }
}

pub fn box_json(b: Box4) -> Value {
    json!([b.0, b.1, b.2, b.3])
}

fn tuple(b: [i64; 4]) -> Box4 {
    (b[0], b[1], b[2], b[3])
}

fn array(b: Box4) -> [i64; 4] {
    [b.0, b.1, b.2, b.3]
}

pub fn in_bounds(b: Box4, image: &RgbImage) -> bool {
    0 <= b.0 && b.0 < b.2 && b.2 <= image.width() as i64 && 0 <= b.1 && b.1 < b.3 && b.3 <= image.height() as i64
}

pub struct HudAnchorCalibrator<C> {
    pub reader: Arc<LargeHudReader>,
    pub slash: Mask,
    pub dot: Mask,
    context: Option<C>,
    last_sequence: Option<i64>,
    last_time: Option<f64>,
    pub registration: Option<HudRegistration>,
    pub count: u32,
    pub reason: String,
    pub ready: bool,
}

impl<C: PartialEq + Clone> HudAnchorCalibrator<C> {
    pub const REQUIRED_FRAMES: u32 = 3;

    pub fn new(large_reader: Arc<LargeHudReader>) -> Self {
        // Complete measured separator from the existing own-hull regression.
        let slash = Mask::from_rows(&["0000001", "0000010", "0000010", "0000100", "0000100", "0001000",
                                      "0001000", "0010000", "0010000", "0100000", "0100000", "1000000"], '1');
        let dot = Mask::from_fn(5, 5, |x, y| (1..4).contains(&x) && (1..4).contains(&y));
        HudAnchorCalibrator { reader: large_reader, slash, dot, context: None, last_sequence: None, last_time: None,
                              registration: None, count: 0, reason: "waiting_for_hud_anchors".into(), ready: false }
    }

    pub fn reset(&mut self, reason: &str) {
        self.registration = None;
        self.count = 0;
        self.ready = false;
        self.reason = reason.into();
    }

    pub fn metadata(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("status".into(), json!(if self.ready { "registered" } else { "pending" }));
        out.insert("reason".into(), json!(self.reason));
        out.insert("consistent_frames".into(), json!(self.count));
        out.insert("required_frames".into(), json!(Self::REQUIRED_FRAMES));
        out.insert("last_acquisition_sequence".into(), json!(self.last_sequence));
        out.insert("last_observed_at".into(), self.last_time.map_or(Value::Null, crate::pyjson::float));
        out.insert("hud_scale".into(), self.registration.as_ref().map_or(Value::Null, |r| crate::pyjson::float(r.scale)));
        out.insert("region_boxes_in_normalized_pixels".into(), Value::Object(self.registration.as_ref()
            .map(|r| r.boxes.iter().map(|(n, b)| (n.clone(), box_json(*b))).collect()).unwrap_or_default()));
        out.insert("validation".into(), json!("geometry_registration_only"));
        out.insert("numeric_accuracy_independently_validated".into(), json!(false));
        out.insert("input_authorized".into(), json!(false));
        out
    }

    pub fn canvas(&self, image: &RgbImage, boxes: &[(String, Box4)]) -> RgbImage {
        let mut result = RgbImage::new(2560, 1440);
        for (name, b) in boxes {
            let destination = self.reader.box_named(name);
            pil::paste(&mut result, &pil::crop(image, b.0, b.1, b.2, b.3), destination.0, destination.1);
        }
        result
    }

    /// The located boxes in insertion order, or the reason none were.
    pub fn locate(&self, image: &RgbImage) -> Result<Vec<(String, Box4)>, &'static str> {
        let (width, height) = (image.width() as i64, image.height() as i64);
        let (left, top, right, bottom) = (width / 5, 0, width * 4 / 5, (height / 3).min(400));
        let title = &self.reader.title;
        let titles = find_template(&white(&pil::crop(image, left, top, right, bottom)), title, 128);
        let title_boxes = unique_boxes(&titles.iter()
            .map(|&(x, y)| [x + left, y + top, x + left + title.width as i64, y + top + title.height as i64]).collect::<Vec<_>>(), 2);
        if title_boxes.len() != 1 {
            return Err("selected_panel_anchor_missing_or_ambiguous");
        }
        let title_box = title_boxes[0];
        let anchor = self.reader.box_named("title_box");
        let (dx, dy) = (title_box[0] - anchor.0, title_box[1] - anchor.1);
        let mut boxes: Vec<(String, Box4)> = ["title_box", "distance_box", "hp_box", "portrait_box"].iter().map(|name| {
            let b = self.reader.box_named(name);
            (name.to_string(), (b.0 + dx, b.1 + dy, b.2 + dx, b.3 + dy))
        }).collect();
        if !boxes.iter().all(|(_, b)| in_bounds(*b, image)) {
            return Err("selected_panel_regions_out_of_bounds");
        }
        // Own hull is located independently of the selected target panel.
        let mut hulls = Vec::new();
        let region = white(&pil::crop(image, 0, 0, width / 4, (height / 3).min(240)));
        let mut canvas = RgbImage::new(2560, 1440);
        let hull_anchor = self.reader.box_named("hull_box");
        for (x, y) in find_template(&region, &self.slash, 128) {
            for offset in [68, 72] {
                let b = (x - offset, y - 3, x - offset + 151, y - 3 + 18);
                if !in_bounds(b, image) {
                    continue;
                }
                pil::paste(&mut canvas, &pil::crop(image, b.0, b.1, b.2, b.3), hull_anchor.0, hull_anchor.1);
                let (current, maximum, reason, _, _) = self.reader.hull(&canvas);
                if reason.is_none() && current.is_some() && maximum.is_some() {
                    hulls.push(array(b));
                }
            }
        }
        let hulls = unique_boxes(&hulls, 2);
        if hulls.len() != 1 {
            return Err("own_hull_anchor_missing_or_ambiguous");
        }
        boxes.push(("hull_box".into(), tuple(hulls[0])));
        // A decimal candidate alone is insufficient: complete text must pass.
        let mut speeds = Vec::new();
        let (sx, sy) = (width * 3 / 10, height / 2);
        let region = white(&pil::crop(image, sx, sy, width * 3 / 4, sy.max(height - 20)));
        let speed_anchor = self.reader.box_named("speed_text_box");
        for (x, y) in find_template(&region, &self.dot, 256) {
            let (dot_x, dot_y) = (x + sx + 1, y + sy + 1);
            for offset in 13..46 {
                let b = (dot_x - offset, dot_y - 22, dot_x - offset + 58, dot_y - 22 + 29);
                if !in_bounds(b, image) {
                    continue;
                }
                pil::paste(&mut canvas, &pil::crop(image, b.0, b.1, b.2, b.3), speed_anchor.0, speed_anchor.1);
                let (value, reason, _) = self.reader.speed(&canvas, &SpeedOptions::default());
                if reason.is_none() && value.is_some() {
                    speeds.push(array(b));
                }
            }
        }
        let speeds = unique_boxes(&speeds, 2);
        if speeds.len() != 1 {
            return Err("speed_anchor_missing_or_ambiguous");
        }
        boxes.push(("speed_text_box".into(), tuple(speeds[0])));
        let candidate = self.canvas(image, &boxes);
        // Independent font/ratio constraints verify the proposed panel offsets.
        let result = self.reader.read(&candidate, Some(0.0));
        if result.get("asteroid_selected") != Some(&json!(true))
            || ["distance", "speed", "target_max_hp", "target_current_hp", "hull_current", "hull_max"]
                .iter().any(|name| result.get(*name).is_none_or(Value::is_null)) {
            return Err("registered_regions_failed_existing_font_guards");
        }
        Ok(boxes)
    }

    /// `scales`: a measured HUD factor (hud_scale.rs) replaces the guessed candidates.
    pub fn update(&mut self, image: &RgbImage, context: Option<C>, sequence: i64, observed_at: f64, scales: Option<&[f64]>) -> Option<RgbImage> {
        if context != self.context {
            self.reset("observation_context_changed");
            self.last_sequence = None;
            self.last_time = None;
            self.context = context;
        }
        if let (Some(last_sequence), Some(last_time)) = (self.last_sequence, self.last_time)
            && (sequence <= last_sequence || observed_at <= last_time) {
            self.reset("waiting_for_distinct_newer_capture");
            return None;
        }
        if self.last_time.is_some_and(|t| observed_at - t > 2.0) {
            self.reset("calibration_observation_gap");
        }
        self.last_sequence = Some(sequence);
        self.last_time = Some(observed_at);
        let (width, height) = (image.width(), image.height());
        let mut scales: Vec<f64> = match scales {
            Some(s) if !s.is_empty() => s.to_vec(),
            _ => vec![1.0, round_to(width as f64 / 2560.0, 4), round_to(height as f64 / 1440.0, 4), 0.75, 1.25, 1.5, 2.0],
        };
        scales.sort_by(|a, b| a.partial_cmp(b).unwrap());
        scales.dedup();
        let mut candidates = Vec::new();
        let mut last_reason = "unsupported_hud_scale";
        for scale in scales {
            if !(0.5..=2.0).contains(&scale) {
                continue;
            }
            let normalized = if scale == 1.0 { image.clone() } else {
                pil::resize_rgb(image, round_int(width as f64 / scale) as usize, round_int(height as f64 / scale) as usize, Filter::Box)
            };
            let located = self.locate(&normalized);
            if let Ok(boxes) = &located {
                let mut boxes = boxes.clone();
                boxes.sort_by(|a, b| a.0.cmp(&b.0));
                candidates.push((HudRegistration { scale, boxes }, normalized));
            }
            if scale == 1.0 {
                last_reason = located.err().unwrap_or("");
            }
        }
        if candidates.len() != 1 {
            self.reset(if candidates.is_empty() { last_reason } else { "multiple_hud_scale_models" });
            return None;
        }
        let (registration, normalized) = candidates.pop().unwrap();
        self.count = if registration.compatible(self.registration.as_ref()) { (self.count + 1).min(Self::REQUIRED_FRAMES) } else { 1 };
        self.registration = Some(registration);
        self.ready = self.count >= Self::REQUIRED_FRAMES;
        self.reason = (if self.ready { "hud_regions_registered" } else { "confirming_hud_regions_across_captures" }).into();
        if self.ready {
            Some(self.canvas(&normalized, &self.registration.as_ref().unwrap().boxes))
        } else {
            None
        }
    }
}
