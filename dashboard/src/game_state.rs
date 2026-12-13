//! Independent, display-only own-ship instruments from current game pixels (`game_state.py`).
//!
//! Unknown layouts register ship bars and speed separately. Registration uses the
//! existing measured font readers; it neither learns values nor grants input.
//!
//! Deviations: the capture context is any `PartialEq + Clone` type; `sequence`/`observed_at`
//! are `Option`s (Python accepted any object and rejected non-int/non-finite ones). Where a
//! display-bar registration (scale 1) meets explicit `scales` without 1, Python raised
//! KeyError on the missing normalized frame; here the source frame is used.

use crate::hud_reader::Box4;
use crate::hud_regions::unique_boxes;
use crate::large_hud_reader::{LargeHudReader, pieces};
use crate::np::{Mask, runs};
use crate::pil::{self, Filter};
use crate::pyjson::{float, round_int, round_to};
use crate::ship_telemetry::ShipTelemetryReader;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub scale: f64,
    /// (name, box), sorted by name.
    pub boxes: Vec<(String, Box4)>,
    pub reader_profile: String,
}

impl Registration {
    pub fn native(scale: f64, mut boxes: Vec<(String, Box4)>) -> Self {
        boxes.sort_by(|a, b| a.0.cmp(&b.0));
        Registration { scale, boxes, reader_profile: "native".into() }
    }

    pub fn get(&self, name: &str) -> Box4 {
        self.boxes.iter().find(|(n, _)| n == name).map(|(_, b)| *b).expect("registered box")
    }

    pub fn compatible(&self, other: Option<&Registration>) -> bool {
        let Some(other) = other else { return false };
        self.reader_profile == other.reader_profile && self.scale == other.scale && self.boxes.iter().all(|(name, b)| {
            let o = other.get(name);
            [(b.0 - o.0).abs(), (b.1 - o.1).abs(), (b.2 - o.2).abs(), (b.3 - o.3).abs()].into_iter().max().unwrap() <= 2
        })
    }
}

#[derive(Clone, Debug)]
pub struct Component {
    pub registration: Option<Registration>,
    pub count: u32,
    pub reason: String,
}

impl Component {
    fn new() -> Self {
        Component { registration: None, count: 0, reason: "waiting_for_ship_anchors".into() }
    }

    pub fn reset(&mut self, reason: &str) {
        self.registration = None;
        self.count = 0;
        self.reason = reason.into();
    }

    pub fn confirm(&mut self, registration: Registration) {
        self.count = if registration.compatible(self.registration.as_ref()) { (self.count + 1).min(3) } else { 1 };
        self.registration = Some(registration);
        self.reason = (if self.count == 3 { "ship_regions_registered" } else { "confirming_ship_regions" }).into();
    }

    pub fn metadata(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("status".into(), json!(if self.count == 3 { "registered" } else { "pending" }));
        out.insert("reason".into(), json!(self.reason));
        out.insert("consistent_frames".into(), json!(self.count));
        out.insert("required_frames".into(), json!(3));
        out.insert("hud_scale".into(), self.registration.as_ref().map_or(Value::Null, |r| float(r.scale)));
        out.insert("reader_profile".into(), self.registration.as_ref().map_or(Value::Null, |r| json!(r.reader_profile)));
        out.insert("region_boxes_in_normalized_pixels".into(), Value::Object(self.registration.as_ref()
            .map(|r| r.boxes.iter().map(|(n, b)| (n.clone(), json!([b.0, b.1, b.2, b.3]))).collect()).unwrap_or_default()));
        out
    }
}

fn bounds(b: Box4, image: &RgbImage) -> bool {
    0 <= b.0 && b.0 < b.2 && b.2 <= image.width() as i64 && 0 <= b.1 && b.1 < b.3 && b.3 <= image.height() as i64
}

fn energy_of(b: Box4) -> Box4 {
    (b.0, b.1 + 24, b.2, b.3 + 24)
}

fn neutral(p: [u8; 3], threshold: u8) -> bool {
    let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
    lo >= threshold && hi - lo < 65
}

fn neutral_mask(rgb: &RgbImage, threshold: u8) -> Mask {
    Mask::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| neutral(rgb.get_pixel(x as u32, y as u32).0, threshold))
}

pub struct GameStateReader<C> {
    pub reader: ShipTelemetryReader,
    bars: Component,
    speed: Component,
    context: Option<(Option<C>, (u32, u32))>,
    sequence: Option<i64>,
    observed_at: Option<f64>,
}

const FIELDS_SHIP: [&str; 4] = ["hull_current", "hull_max", "energy_current", "energy_max"];

impl<C: PartialEq + Clone> GameStateReader<C> {
    pub fn new(large_reader: Arc<LargeHudReader>) -> Self {
        GameStateReader { reader: ShipTelemetryReader::new(large_reader), bars: Component::new(), speed: Component::new(),
                          context: None, sequence: None, observed_at: None }
    }

    fn reset_components(&mut self, reason: &str) {
        self.bars.reset(reason);
        self.speed.reset(reason);
    }

    pub fn reset(&mut self, reason: &str) {
        self.reset_components(reason);
        self.context = None;
        self.sequence = None;
        self.observed_at = None;
    }

    pub fn components(&self) -> (&Component, &Component) {
        (&self.bars, &self.speed)
    }

    fn empty() -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("profile".into(), json!("native-ship-telemetry"));
        out.insert("display_only".into(), json!(true));
        for name in ["speed", "hull_current", "hull_max", "energy_current", "energy_max"] {
            out.insert(name.into(), Value::Null);
        }
        out.insert("reasons".into(), json!({}));
        out
    }

    fn canvas(&self, image: &RgbImage, boxes: &[(String, Box4)]) -> RgbImage {
        let mut canvas = RgbImage::new(2560, 1440);
        let hull = self.reader.reader.box_named("hull_box");
        for (name, b) in boxes {
            let destination = match name.as_str() {
                "speed" => self.reader.reader.box_named("speed_text_box"),
                "energy" => energy_of(hull),
                _ => hull,
            };
            pil::paste(&mut canvas, &pil::crop(image, b.0, b.1, b.2, b.3), destination.0, destination.1);
        }
        canvas
    }

    /// Locate the existing reader's translucent diagonal contrast anchor: (x, y) candidates.
    pub fn separators(image: &RgbImage) -> Vec<(i64, i64)> {
        let light = ShipTelemetryReader::light(image);
        let (height, width) = (image.height() as usize, image.width() as usize);
        if height < 12 || width < 11 {
            return Vec::new();
        }
        let (sh, sw) = (height - 11, width - 10);
        let line = ShipTelemetryReader::slash_line();
        let mut valid = vec![true; sh * sw];
        for (row, expected) in line.iter().enumerate() {
            for y in 0..sh {
                for x in 0..sw {
                    let i = y * sw + x;
                    if !valid[i] {
                        continue;
                    }
                    let at = |column: usize| light[(row + y) * width + column + x];
                    let mut peak = 0;
                    let mut maximum = at(2);
                    for (k, column) in (3..9).enumerate() {
                        if at(column) > maximum {
                            maximum = at(column);
                            peak = k + 1;
                        }
                    }
                    let backgrounds = [at(0), at(1), at(9), at(10)];
                    let total = 0.0 + backgrounds[0] + backgrounds[1] + backgrounds[2] + backgrounds[3];
                    let low = backgrounds.iter().cloned().fold(f64::INFINITY, f64::min);
                    let high = backgrounds.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                    let background = (total - low - high) / 2.0;
                    valid[i] = maximum - background >= 20.0 && (peak as f64 - expected).abs() <= 0.65;
                }
            }
        }
        let found: Vec<(i64, i64)> = (0..sh * sw).filter(|&i| valid[i]).map(|i| ((i % sw) as i64 + 2, (i / sw) as i64)).collect();
        // Cap candidate work; repeated anchors remain ambiguous.
        if found.len() <= 128 { found } else { Vec::new() }
    }

    /// Propose centered ratio crops; the unchanged ratio reader validates.
    fn ratio_boxes(&self, image: &RgbImage, slash_x: i64, slash_y: i64) -> Vec<Box4> {
        let top = slash_y - 3;
        let (left, right) = ((slash_x - 110).max(0), (image.width() as i64).min(slash_x + 117));
        if top < 0 || top + 18 > image.height() as i64 {
            return Vec::new();
        }
        let rgb = pil::crop(image, left, top, right, top + 18);
        let local_x = (slash_x - left) as usize;
        let mut candidates = BTreeSet::new();
        for threshold in [100, 120, 140, 160] {
            let mut a = neutral_mask(&rgb, threshold);
            a.fill(0, a.height, local_x, local_x + 7, false);
            let found = pieces(&a);
            let before: Vec<_> = found.iter().filter(|g| g.1 <= local_x).cloned().collect();
            let after: Vec<_> = found.iter().filter(|g| g.0 >= local_x + 7).cloned().collect();
            let currents: Vec<&[_]> = (1..=before.len().min(5)).map(|count| &before[before.len() - count..])
                .filter(|g| self.reader.number(g).is_some()).collect();
            let maxima: Vec<&[_]> = (1..=after.len().min(5)).map(|count| &after[..count])
                .filter(|g| self.reader.number(g).is_some()).collect();
            for current in &currents {
                for maximum in &maxima {
                    let center = left as f64 + (current[0].0 + maximum[maximum.len() - 1].1) as f64 / 2.0;
                    let x = round_int(center - 75.5);
                    let b = (x, top, x + 151, top + 18);
                    if bounds(b, image) {
                        candidates.insert(b);
                    }
                }
            }
        }
        candidates.into_iter().collect()
    }

    fn locate_bars(&self, image: &RgbImage) -> Vec<Vec<(String, Box4)>> {
        // Own ship is the first panel in the upper left; squadron cards are not substitutes.
        let corner = pil::crop(image, 0, 0, (image.width() as i64 / 4).min(384), (image.height() as i64 / 4).min(240));
        let mut candidates = Vec::new();
        for (x, y) in Self::separators(&corner) {
            for hull in self.ratio_boxes(&corner, x, y) {
                if hull.0 > 192 || hull.1 > 140 {
                    continue;
                }
                let energy = energy_of(hull);
                if !bounds(energy, image) {
                    continue;
                }
                let thresholds = [100, 120, 140, 160];
                if self.reader.ratio(image, hull, &thresholds).2.is_none() && self.reader.ratio(image, energy, &thresholds).2.is_none() {
                    candidates.push([hull.0, hull.1, hull.2, hull.3]);
                }
            }
        }
        unique_boxes(&candidates, 2).into_iter()
            .map(|b| vec![("hull".to_string(), (b[0], b[1], b[2], b[3])), ("energy".to_string(), energy_of((b[0], b[1], b[2], b[3])))])
            .collect()
    }

    /// Exact 3x3 positive raster with an empty one-pixel border, at each threshold.
    fn dots(brightness: &[i16], width: usize, height: usize) -> BTreeSet<(usize, usize)> {
        let mut found = BTreeSet::new();
        if height <= 4 || width <= 4 {
            return found;
        }
        let (sh, sw) = (height - 4, width - 4);
        let mut center = vec![i16::MAX; sh * sw];
        let mut border = vec![i16::MIN; sh * sw];
        for y in 0..sh {
            for x in 0..sw {
                let i = y * sw + x;
                for dy in 0..5 {
                    for dx in 0..5 {
                        let v = brightness[(y + dy) * width + x + dx];
                        if dy == 0 || dy == 4 || dx == 0 || dx == 4 {
                            border[i] = border[i].max(v);
                        } else {
                            center[i] = center[i].min(v);
                        }
                    }
                }
            }
        }
        for threshold in [80, 100, 110, 120, 140, 160] {
            let hits: Vec<(usize, usize)> = (0..sh * sw).filter(|&i| center[i] >= threshold && border[i] < threshold)
                .map(|i| (i % sw, i / sw)).collect();
            if hits.len() <= 256 {
                found.extend(hits);
            }
        }
        found
    }

    fn speed_origins(image: &RgbImage, dot_x: i64, dot_y: i64) -> BTreeSet<i64> {
        let (left, top) = ((dot_x - 55).max(0), dot_y - 22);
        let mut starts = BTreeSet::new();
        if top < 0 {
            return starts;
        }
        let rgb = pil::crop(image, left, top + 4, dot_x, top + 25);
        for threshold in [80, 100, 110, 120, 140, 160] {
            let found = runs(&neutral_mask(&rgb, threshold).any_columns());
            if found.is_empty() || !(3..=7).contains(&(dot_x - left - found[found.len() - 1].1 as i64)) {
                continue;
            }
            // Include every adjacent component of the same number.
            let mut first = found.len() - 1;
            while first > 0 && found[first].0 as i64 - found[first - 1].1 as i64 <= 7 {
                first -= 1;
            }
            let start = left + found[first].0 as i64;
            starts.insert(start - 2);
            starts.insert(start - 4);
        }
        starts
    }

    fn speed_leading_clear(image: &RgbImage, b: Box4) -> bool {
        let rgb = pil::crop(image, (b.0 - 14).max(0), b.1 + 4, b.0, b.1 + 25);
        !rgb.pixels().any(|p| neutral(p.0, 80))
    }

    fn locate_speed(&self, image: &RgbImage) -> Vec<Vec<(String, Box4)>> {
        let (w, h) = (image.width() as i64, image.height() as i64);
        let (left, top) = (w * 3 / 10, h / 2);
        let region = pil::crop(image, left, top, w * 3 / 4, top.max(h - 20));
        let brightness: Vec<i16> = region.pixels().map(|p| {
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            if (hi - lo) < 65 { lo as i16 } else { 0 }
        }).collect();
        let dots = Self::dots(&brightness, region.width() as usize, region.height() as usize);
        let mut boxes = Vec::new();
        let mut canvas = RgbImage::new(2560, 1440);
        let anchor = self.reader.reader.box_named("speed_text_box");
        for (x, y) in dots {
            let (dot_x, dot_y) = (x as i64 + left + 1, y as i64 + top + 1);
            for origin in Self::speed_origins(image, dot_x, dot_y) {
                let b = (origin, dot_y - 22, origin + 58, dot_y - 22 + 29);
                if !bounds(b, image) || !Self::speed_leading_clear(image, b) {
                    continue;
                }
                pil::paste(&mut canvas, &pil::crop(image, b.0, b.1, b.2, b.3), anchor.0, anchor.1);
                if self.agreed_speed(&canvas).is_some() {
                    boxes.push([b.0, b.1, b.2, b.3]);
                }
            }
        }
        unique_boxes(&boxes, 2).into_iter().map(|b| vec![("speed".to_string(), (b[0], b[1], b[2], b[3]))]).collect()
    }

    /// The speed two or more thresholds agree on.
    fn agreed_speed(&self, canvas: &RgbImage) -> Option<f64> {
        let valid: Vec<f64> = [80, 100, 110, 120, 140, 160].iter()
            .filter_map(|&t| self.reader.reader.speed(canvas, &self.reader.speed_options(t)).0).collect();
        (valid.len() >= 2 && valid.iter().all(|&v| v == valid[0])).then(|| valid[0])
    }

    fn current(&self, normalized: &RgbImage, registration: &Registration) -> Map<String, Value> {
        if registration.reader_profile != "native" {
            return self.reader.read_display_bars(normalized).expect("display profile for the registered frame size");
        }
        self.reader.read(&self.canvas(normalized, &registration.boxes))
    }

    /// Measure the accepted number in source pixels, including its origin.
    fn speed_source_footprint(normalized: &RgbImage, registration: &Registration, source_size: (u32, u32)) -> Option<([f64; 4], [f64; 2])> {
        let b = registration.get("speed");
        let mask = neutral_mask(&pil::crop(normalized, b.0, b.1, b.2, b.3), 80);
        let (ys, xs) = mask.where_();
        if xs.is_empty() {
            return None;
        }
        let factors = (source_size.0 as f64 / normalized.width() as f64, source_size.1 as f64 / normalized.height() as f64);
        let glyph = [b.0 + *xs.iter().min().unwrap() as i64, b.1 + *ys.iter().min().unwrap() as i64,
                     b.0 + *xs.iter().max().unwrap() as i64 + 1, b.1 + *ys.iter().max().unwrap() as i64 + 1];
        Some(([glyph[0] as f64 * factors.0, glyph[1] as f64 * factors.1, glyph[2] as f64 * factors.0, glyph[3] as f64 * factors.1],
              [b.0 as f64 * factors.0, b.1 as f64 * factors.1]))
    }

    /// Collapse agreeing scale hypotheses for the same complete number.
    fn deduplicate_speed_models(&self, candidates: Vec<Registration>, normalized: &[(f64, RgbImage)], source_size: (u32, u32)) -> Vec<Registration> {
        let explicit = [1.0, 0.75, 1.2, 1.25, 1.5, 2.0];
        let mut ordered = candidates;
        ordered.sort_by(|a, b| (!explicit.contains(&a.scale), a.scale).partial_cmp(&(!explicit.contains(&b.scale), b.scale)).unwrap());
        let mut models: Vec<(Registration, Option<f64>, Option<([f64; 4], [f64; 2])>)> = Vec::new();
        for candidate in ordered {
            let image = frame_at(normalized, candidate.scale);
            let value = self.current(image, &candidate)["speed"].as_f64();
            let footprint = Self::speed_source_footprint(image, &candidate, source_size);
            let mut same = false;
            if let (Some(value), Some((glyph, origin))) = (value, footprint) {
                for (previous, previous_value, previous_footprint) in &models {
                    let Some((old_glyph, old_origin)) = previous_footprint else { continue };
                    if *previous_value != Some(value) {
                        continue;
                    }
                    let near = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(f64::NEG_INFINITY, f64::max) <= 2.0;
                    if (candidate.scale / previous.scale - 1.0).abs() <= 0.02 && near(&glyph, old_glyph) && near(&origin, old_origin) {
                        same = true;
                        break;
                    }
                }
            }
            if !same {
                models.push((candidate, value, footprint));
            }
        }
        models.into_iter().map(|(c, _, _)| c).collect()
    }

    /// `scales`: a measured HUD factor (hud_scale.rs) replaces the guessed candidates.
    pub fn read(&mut self, image: &RgbImage, context: Option<C>, sequence: Option<i64>, observed_at: Option<f64>, scales: Option<&[f64]>) -> Map<String, Value> {
        let mut result = Self::empty();
        let size = image.dimensions();
        let identity = (context, size);
        if self.context.as_ref() != Some(&identity) {
            self.reset_components("observation_context_changed");
            self.sequence = None;
            self.observed_at = None;
            self.context = Some(identity);
        }
        let valid_identity = sequence.is_some_and(|s| s >= 0) && observed_at.is_some_and(f64::is_finite);
        let rejected = !valid_identity || (self.sequence.is_some()
            && (sequence.unwrap() <= self.sequence.unwrap() || observed_at.unwrap() <= self.observed_at.unwrap()));
        if rejected {
            self.reset_components("waiting_for_distinct_newer_capture");
            result.insert("reasons".into(), json!({"hull": "waiting_for_distinct_newer_capture",
                "energy": "waiting_for_distinct_newer_capture", "speed": "waiting_for_distinct_newer_capture"}));
        } else {
            let observed_at = observed_at.unwrap();
            if self.observed_at.is_some_and(|t| observed_at - t > 2.0) {
                self.reset_components("calibration_observation_gap");
            }
            self.sequence = sequence;
            self.observed_at = Some(observed_at);
            if size == (2560, 1440) {
                let mut result = self.reader.read(image);
                result.insert("calibration".into(), json!({"status": "existing_profile", "reason": "native_profile_size",
                    "source_frame_size": [size.0, size.1], "validation": "native_profile_size",
                    "input_authorized": false, "numeric_accuracy_independently_validated": false}));
                return result;
            }
            let (width, height) = (size.0 as f64, size.1 as f64);
            let mut scales: Vec<f64> = match scales {
                Some(s) if !s.is_empty() => s.to_vec(),
                _ => vec![1.0, round_to(width / 2560.0, 4), round_to(height / 1440.0, 4), 0.75, 1.2, 1.25, 1.5, 2.0],
            };
            // A measured factor moves a little between frames; keep the registered ones readable.
            scales.extend([&self.bars, &self.speed].iter().filter_map(|c| c.registration.as_ref().map(|r| r.scale)));
            scales.sort_by(|a, b| a.partial_cmp(b).unwrap());
            scales.dedup();
            let normalized: Vec<(f64, RgbImage)> = scales.iter().filter(|s| (0.5..=2.0).contains(*s)).map(|&scale| {
                (scale, if scale == 1.0 { image.clone() } else {
                    pil::resize_rgb(image, round_int(width / scale) as usize, round_int(height / scale) as usize, Filter::Box)
                })
            }).collect();
            for own_ship in [true, false] {
                let name = if own_ship { "own_ship" } else { "speed" };
                let fields: &[&str] = if own_ship { &FIELDS_SHIP } else { &["speed"] };
                let instruments: &[&str] = if own_ship { &["hull", "energy"] } else { &["speed"] };
                let component = if own_ship { self.bars.clone() } else { self.speed.clone() };
                let mut current = None;
                if let Some(registration) = &component.registration {
                    let frame = frame_at_or(&normalized, registration.scale, image);
                    let read = self.current(frame, registration);
                    let keep = if own_ship {
                        !((read["hull_current"].is_null() && read["energy_current"].is_null())
                          || (component.count < 3 && (read["hull_current"].is_null() || read["energy_current"].is_null())))
                    } else {
                        !read["speed"].is_null() && Self::speed_leading_clear(frame, registration.get("speed"))
                    };
                    current = keep.then_some(read);
                }
                let geometry_validated = current.is_some();
                let mut candidates: Vec<Registration> = Vec::new();
                if current.is_none() {
                    for (scale, frame) in &normalized {
                        let located = if own_ship { self.locate_bars(frame) } else { self.locate_speed(frame) };
                        candidates.extend(located.into_iter().map(|boxes| Registration::native(*scale, boxes)));
                    }
                }
                if own_ship && current.is_none()
                    && let Some(display) = self.reader.read_display_bars(image)
                    && !display["hull_current"].is_null() && !display["energy_current"].is_null() {
                    let mut boxes: Vec<(String, Box4)> = display["boxes"].as_object().unwrap().iter().map(|(n, b)| {
                        let v: Vec<i64> = b.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
                        (n.clone(), (v[0], v[1], v[2], v[3]))
                    }).collect();
                    boxes.sort_by(|a, b| a.0.cmp(&b.0));
                    candidates = vec![Registration { scale: 1.0, boxes, reader_profile: display["profile"].as_str().unwrap().into() }];
                }
                if !own_ship && candidates.len() > 1 {
                    candidates = self.deduplicate_speed_models(candidates, &normalized, size);
                }
                let mut component = component;
                if geometry_validated {
                    component.confirm(component.registration.clone().unwrap());
                    if component.count < 3 {
                        current = None;
                    }
                } else if candidates.len() == 1 {
                    component.confirm(candidates.pop().unwrap());
                    if component.count == 3 {
                        let registration = component.registration.as_ref().unwrap();
                        current = Some(self.current(frame_at_or(&normalized, registration.scale, image), registration));
                    }
                } else if candidates.is_empty() && own_ship && component.count == 3 {
                    // A known bar location can still supply the intact current instrument. Never reuse a value.
                    let registration = component.registration.as_ref().unwrap();
                    let read = self.current(frame_at_or(&normalized, registration.scale, image), registration);
                    if read["hull_current"].is_null() && read["energy_current"].is_null() {
                        component.reset("own_ship_anchor_missing_or_ambiguous");
                    } else {
                        current = Some(read);
                    }
                } else {
                    component.reset(&if candidates.is_empty() { format!("{name}_anchor_missing_or_ambiguous") }
                                     else { format!("{name}_multiple_geometry_models") });
                }
                if let Some(current) = &current {
                    for field in fields {
                        result.insert(field.to_string(), current[*field].clone());
                    }
                    for instrument in instruments {
                        if let Some(reason) = current["reasons"].get(*instrument) {
                            result["reasons"].as_object_mut().unwrap().insert(instrument.to_string(), reason.clone());
                        }
                    }
                } else {
                    for instrument in instruments {
                        result["reasons"].as_object_mut().unwrap().insert(instrument.to_string(), json!(component.reason));
                    }
                }
                if own_ship { self.bars = component } else { self.speed = component }
            }
        }
        let components = [("own_ship", self.bars.metadata()), ("speed", self.speed.metadata())];
        let registered = components.iter().filter(|(_, m)| m["status"] == "registered").count();
        result.insert("calibration".into(), json!({
            "status": if registered == 2 { "registered" } else if registered > 0 { "partial" } else { "pending" },
            "reason": "independent_ship_instruments",
            "components": Value::Object(components.into_iter().map(|(n, m)| (n.to_string(), Value::Object(m))).collect()),
            "source_frame_size": [size.0, size.1],
            "last_acquisition_sequence": self.sequence,
            "last_observed_at": self.observed_at.map_or(Value::Null, float),
            "validation": "geometry_registration_only",
            "numeric_accuracy_independently_validated": false,
            "input_authorized": false}));
        result
    }
}

fn frame_at(normalized: &[(f64, RgbImage)], scale: f64) -> &RgbImage {
    &normalized.iter().find(|(s, _)| *s == scale).expect("normalized frame at the registered scale").1
}

fn frame_at_or<'a>(normalized: &'a [(f64, RgbImage)], scale: f64, image: &'a RgbImage) -> &'a RgbImage {
    normalized.iter().find(|(s, _)| *s == scale).map(|(_, f)| f).unwrap_or(image)
}
