//! Conservative selected-marker scan evidence from annotated native textures (`selected_scan_vision.py`).
//!
//! Blue/purple scan appearance and bounded resource colors use reviewed native
//! marker crops. Cursor glow, gray rocks and missing/occluded markers stay unknown.
//! Absence of color NEVER proves unscanned. A transition needs a separately reviewed
//! unscanned baseline and uninterrupted local selection-track evidence. This does
//! not locate unselected rocks or identify world objects. Resource observations
//! are display-only; they do not prove a new scan, quantity, or mining reward.
//!
//! Deviations: `_PHASE` is a process-wide mutex (`reset_phase` sets Python's initial value);
//! boxes are integer tuples by type, so Python's non-int box check has no counterpart.

use crate::hud_reader::Box4;
use crate::hud_scale::{ScaledFont, despeckle};
use crate::np::{Mask, colorsys_rgb_to_hsv};
use crate::pil::{self, Filter};
use crate::pyjson::{float, round_int};
use crate::scan_catalog::{CandidateObservation, overlap};
use crate::tracking::SelectionTrack;
use image::RgbImage;
use serde_json::{Value, json};
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedMarkerLocation {
    pub box_: Option<Box4>,
    pub reason: &'static str,
    pub label_matches: usize,
}

fn location(box_: Option<Box4>, reason: &'static str, label_matches: usize) -> SelectedMarkerLocation {
    SelectedMarkerLocation { box_, reason, label_matches }
}

fn neutral_text_mask(image: &RgbImage, minimum: u8) -> Mask {
    Mask::from_fn(image.width() as usize, image.height() as usize, |x, y| {
        let p = image.get_pixel(x as u32, y as u32).0;
        let (low, high) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        low > minimum && (high - low) < 35
    })
}

/// The ASTEROID label over a selected rock at one text size, with what hangs off its top left
/// corner: the box of the ore's icon and the red bar's area.
struct Label {
    template: Mask,
    icon: (i64, i64),
    bar: (i64, i64),
}

fn label_template(name: &str) -> Mask {
    let path = crate::repo::root().join("dashboard/assets/data").join(name);
    neutral_text_mask(&image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).to_rgb8(), 110)
}

/// The usual label, and a smaller one under the same bracket: the second account's game writes the
/// names over things at 5/6 of the size (4K, UI Scale 150% on both, live 2026-12-28). Until it was
/// known no marker was found there, and each rock went by the clicked blob's colour.
static LABELS: LazyLock<[Label; 2]> = LazyLock::new(|| [
    Label { template: label_template("selected-asteroid-label.png"), icon: (24, 36), bar: (0, 24) },
    Label { template: label_template("selected-asteroid-label-small.png"), icon: (15, 33), bar: (-8, 20) },
]);
/// Which of LABELS was found last: the game's text size does not change within a session.
static LAST_LABEL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Find one ASTEROID world label in native large-HUD flight view.
///
/// A fresh HUD selected-asteroid observation is a separate prerequisite. This
/// locator is not scene discovery; occlusion, other layouts or multiple labels
/// remain unknown. It never clicks an inferred location. `native_equivalent`:
/// another size resampled so the HUD is native size (read_selected_marker);
/// the sidebar and lower HUD exclusions stay anchored to the right and bottom.
/// `near`: a box where the label was last found; only the area around it is searched.
pub fn locate_selected_marker(image: &RgbImage, selected_asteroid_verified: bool, native_equivalent: bool, near: Option<Box4>) -> SelectedMarkerLocation {
    if !selected_asteroid_verified {
        return location(None, "selected_asteroid_unverified", 0);
    }
    let (iw, ih) = (image.width() as i64, image.height() as i64);
    if (iw, ih) != (2560, 1440) && !(native_equivalent && iw > 2010 && ih > 1040) {
        return location(None, "unsupported_selected_marker_frame_geometry", 0);
    }
    use std::sync::atomic::Ordering;
    let last = LAST_LABEL.load(Ordering::Relaxed);
    let first = locate_label(image, &LABELS[last], near);
    if first.box_.is_some() {
        return first;
    }
    let other = locate_label(image, &LABELS[1 - last], near);
    if other.box_.is_some() {
        LAST_LABEL.store(1 - last, Ordering::Relaxed);
        return other;
    }
    first
}

/// One ASTEROID label of this text size with the selection's red bar under it.
fn locate_label(image: &RgbImage, label: &Label, near: Option<Box4>) -> SelectedMarkerLocation {
    let (iw, ih) = (image.width() as i64, image.height() as i64);
    let template = &label.template;
    let (height, width) = template.shape();
    // Exclude target-panel title, sidebar, chat and own lower control HUD.
    // The reviewed Exrun label is translucent: its complete native glyphs
    // agree at 100, while 110 erases a quarter of the template ink.
    let (mut left, mut top, mut right, mut bottom) = (0, 200, iw - 550, ih - 400);
    if let Some(near) = near {
        (left, top) = (left.max(near.0 - 320), top.max(near.1 - 320));
        (right, bottom) = (right.min(near.2 + 320), bottom.min(near.3 + 320));
        if right - left < 2 * width as i64 || bottom - top < 2 * height as i64 {
            return location(None, "selected_marker_absent_or_multiple", 0);
        }
    }
    let area = neutral_text_mask(&pil::crop(image, left, top, right, bottom), 100);
    let shape = (area.height + 1 - height, area.width + 1 - width);
    let (py, px) = template.where_();
    let (ny, nx) = template.not().where_();
    let glyphs = crate::np::runs(&template.any_columns());
    let mut hits = vec![0u8; shape.0 * shape.1];
    let mut misses = vec![0u8; shape.0 * shape.1];
    for index in 0..10 {
        let (y, x) = (py[index * py.len() / 10], px[index * px.len() / 10]);
        let (my, mx) = (ny[index * ny.len() / 10], nx[index * nx.len() / 10]);
        for yy in 0..shape.0 {
            for xx in 0..shape.1 {
                hits[yy * shape.1 + xx] += area.get(y + yy, x + xx) as u8;
                misses[yy * shape.1 + xx] += !area.get(my + yy, mx + xx) as u8;
            }
        }
    }
    let candidates: Vec<(usize, usize)> = (0..shape.0 * shape.1).filter(|&i| hits[i] >= 5 && misses[i] >= 9)
        .map(|i| (i / shape.1, i % shape.1)).collect();
    if candidates.len() > 4096 {
        return location(None, "selected_marker_search_ambiguous_or_cluttered", 0);
    }
    let ink = template.count() as f64;
    let mut matches: Vec<(f64, i64, i64)> = Vec::new();
    for (y, x) in candidates {
        let patch = area.slice(y, y + height, x, x + width);
        let common = patch.and(template).count() as f64;
        let recall = common / ink;
        let precision = common / patch.count().max(1) as f64;
        let complete_letters = glyphs.iter().all(|&(l, r)| {
            let letter = template.slice(0, height, l, r);
            patch.slice(0, height, l, r).and(&letter).count() as f64 / letter.count() as f64 >= 0.6
        });
        if recall >= 0.8 && precision >= 0.85 && complete_letters {
            matches.push((recall + precision, x as i64 + left, y as i64 + top));
        }
    }
    // Adjacent antialias matches are the same label; preserve distinct labels.
    matches.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let mut labels: Vec<(f64, i64, i64)> = Vec::new();
    for (score, x, y) in matches {
        if !labels.iter().any(|&(_, ox, oy)| (x - ox).abs() <= 3 && (y - oy).abs() <= 3) {
            labels.push((score, x, y));
        }
    }
    // Other labelled rocks (scanned ones, squad targets) show the same label; only
    // the selected one carries the red bar across the top of its frame.
    let selected: Vec<&(f64, i64, i64)> = labels.iter().filter(|l| selection_bar(image, l.1 + label.bar.0, l.2 + label.bar.1)).collect();
    if selected.len() != 1 {
        return location(None, "selected_marker_absent_or_multiple", selected.len());
    }
    let (_, x, y) = *selected[0];
    let (x, y) = (x + label.icon.0, y + label.icon.1);
    location(Some((x, y, x + 56, y + 44)), "measured_world_label_located", labels.len())
}

/// The selection's red bar in the 100 x 14 px at (x, y): 319-777 red px on reviewed native markers.
fn selection_bar(image: &RgbImage, x: i64, y: i64) -> bool {
    pil::crop(image, x, y, x + 100, y + 14).pixels().filter(|p| {
        let [r, g, b] = p.0.map(i16::from);
        r >= 120 && r >= 2 * g + 20 && r >= 2 * b + 10
    }).count() >= 150
}

/// The range the game prints under the selected rock's bracket (`box`), or None.
///
/// The fallback when the target card's range sits on bright scenery. The label is
/// neutral grey under the bracket's lower-left part; it is cut out by colour (bright,
/// or grey and less blue than a nebula), and its digits are the blobs of digit
/// height standing on one line. How far under `box` the line sits follows the bracket.
pub fn read_label_distance(image: &RgbImage, b: Box4, scale: f64, font: &ScaledFont) -> Option<i64> {
    let k = scale / 1.2972;
    let (x0, _, x1, y1) = (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64);
    let (left, top) = (((x0 - 70.0 * k) as i64).max(0), ((y1 - 10.0 * k) as i64).max(0));
    let rgb = pil::crop(image, left, top, (x1 + 80.0 * k) as i64, (y1 + 80.0 * k) as i64);
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let spread = |x: usize, y: usize| {
        let p = rgb.get_pixel(x as u32, y as u32).0.map(i32::from);
        (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]))
    };
    let masks = [Mask::from_fn(w, h, |x, y| { let (high, low) = spread(x, y); low > 140 && high - low < 25 }),
                 Mask::from_fn(w, h, |x, y| { let (high, low) = spread(x, y); high - low < 14 && high > 110 && high < 215 })];
    for mask in masks {
        let mask = despeckle(&mask, round_int(5.0 * scale * scale), 0);
        let components = crate::cv::connected_components(&mask.data, w, h, 8);
        // Digit-sized blobs (23 k tall at every HUD size); the bracket's strokes are wider or thinner.
        let mut blobs: Vec<(usize, usize, usize, usize, usize)> = components.stats.iter().enumerate().skip(1)
            .filter(|(_, s)| 16.0 * k <= s.height as f64 && s.height as f64 <= 30.0 * k && 2 <= s.width && s.width as f64 <= 22.0 * k)
            .map(|(i, s)| (s.left, s.top, s.width, s.height, i)).collect();
        blobs.sort();
        let mut lines: Vec<Vec<(usize, usize, usize, usize, usize)>> = Vec::new();
        for blob in blobs {
            // Same bottom and height as the line's last digit, and close beside it.
            let line = lines.iter_mut().find(|line| {
                let last = line[line.len() - 1];
                ((last.1 + last.3) as f64 - (blob.1 + blob.3) as f64).abs() <= 3.0 * k
                    && (last.3 as f64 - blob.3 as f64).abs() <= 3.0 * k
                    && blob.0 as f64 - last.0 as f64 - last.2 as f64 <= 10.0 * k
            });
            match line {
                None => lines.push(vec![blob]),
                Some(line) => line.push(blob),
            }
        }
        lines.sort_by_key(|line| line[0].1); // the nearest line under the bracket first
        for line in lines {
            if !(3..=5).contains(&line.len()) {
                continue;
            }
            let text: String = line.iter().map(|&(x, y, bw, bh, i)| {
                let glyph = Mask::from_fn(bw, bh, |gx, gy| components.labels[(y + gy) * w + x + gx] == i as u32);
                font.classify(&glyph, crate::hud_scale::DIGITS, 0.0).unwrap_or('?')
            }).collect();
            if text.chars().all(|c| c.is_ascii_digit()) && !text.starts_with('0') {
                return text.parse().ok();
            }
        }
    }
    None
}

/// Where read_selected_marker last found the label: resampling phase, frame size, box in frame pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    pub last: f64,
    pub size: Option<(u32, u32)>,
    pub box_: Option<Box4>,
    pub missed: usize,
}

pub static PHASE: Mutex<Phase> = Mutex::new(Phase { last: 1.0, size: None, box_: None, missed: 0 });

/// Python's initial `_PHASE`.
pub fn reset_phase() {
    *PHASE.lock().unwrap() = Phase { last: 1.0, size: None, box_: None, missed: 0 };
}

/// (box in image pixels or None, MarkerClassification or None, reason).
///
/// The native frame is read as is. At another size with a measured HUD scale
/// the frame is resampled by 1 / scale, so the label and its texture are native
/// size for the reviewed template and pixel-count limits. The translucent label
/// is sensitive to the resampling phase, so 0.3% either side is tried too.
pub fn read_selected_marker(image: &RgbImage, selected_asteroid_verified: bool, hud_scale: Option<f64>)
    -> (Option<Box4>, Option<MarkerClassification>, &'static str) {
    let mut phase = PHASE.lock().unwrap();
    // (native image or None, scale, factor)
    let mut attempts: Vec<(bool, f64, Option<f64>)> = if image.dimensions() == (2560, 1440) && hud_scale.is_none_or(|s| (s - 1.0).abs() < 0.01) {
        vec![(true, 1.0, None)]
    } else if let Some(hud_scale) = hud_scale.filter(|s| (0.5..=2.5).contains(s)) {
        // The phase that found the label last goes first: live it took 2.4 tries a frame.
        let mut order = vec![1.0, 0.997, 1.003];
        order.sort_by_key(|&factor| factor != phase.last);
        order.into_iter().map(|factor| (false, hud_scale * factor, Some(factor))).collect()
    } else {
        return (None, None, "hud_scale_unverified");
    };
    // Around the last label first, then each phase over the whole view.
    // A label not found last frame gets one whole-view try a frame, the phases taking turns.
    let near = if phase.size == Some(image.dimensions()) && phase.missed == 0 { phase.box_ } else { None };
    if phase.missed > 0 {
        attempts = vec![attempts[phase.missed % attempts.len()]];
    }
    let mut tries: Vec<(bool, f64, Option<f64>, Option<Box4>)> = Vec::new();
    if near.is_some() {
        tries.push((attempts[0].0, attempts[0].1, attempts[0].2, near));
    }
    tries.extend(attempts.iter().map(|&(native, scale, factor)| (native, scale, factor, None)));
    let mut resized: Vec<(f64, RgbImage)> = Vec::new();
    let mut found = location(None, "", 0);
    for (native, scale, factor, around) in tries {
        if !native && !resized.iter().any(|(s, _)| *s == scale) {
            resized.push((scale, pil::resize_rgb(image, round_int(image.width() as f64 / scale) as usize,
                                                 round_int(image.height() as f64 / scale) as usize, Filter::Bilinear)));
        }
        let frame = if native { image } else { &resized.iter().find(|(s, _)| *s == scale).unwrap().1 };
        let factor_to_image = image.width() as f64 / frame.width() as f64;
        let to_image = |b: Box4| (round_int(b.0 as f64 * factor_to_image), round_int(b.1 as f64 * factor_to_image),
                                  round_int(b.2 as f64 * factor_to_image), round_int(b.3 as f64 * factor_to_image));
        let near = around.map(|b| (round_int(b.0 as f64 / factor_to_image), round_int(b.1 as f64 / factor_to_image),
                                   round_int(b.2 as f64 / factor_to_image), round_int(b.3 as f64 / factor_to_image)));
        found = locate_selected_marker(frame, selected_asteroid_verified, scale != 1.0, near);
        if let Some(b) = found.box_ {
            *phase = Phase { last: factor.unwrap_or(1.0), size: Some(image.dimensions()), box_: Some(to_image(b)), missed: 0 };
            let classification = classify_selected_marker(frame, b, true, scale != 1.0);
            return (Some(to_image(b)), Some(classification), found.reason);
        }
        if found.reason == "selected_asteroid_unverified" {
            return (None, None, found.reason);
        }
    }
    phase.missed += 1;
    (None, None, found.reason)
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarkerClassification {
    pub scan_state: &'static str,
    pub reason: &'static str,
    pub bright_chromatic_pixels: usize,
    pub bright_chromatic_fraction: f64,
    pub resource: Option<&'static str>,
    pub resource_reason: &'static str,
}

impl MarkerClassification {
    fn new(scan_state: &'static str, reason: &'static str, pixels: usize, fraction: f64) -> Self {
        MarkerClassification { scan_state, reason, bright_chromatic_pixels: pixels, bright_chromatic_fraction: fraction,
                               resource: None, resource_reason: "resource_color_unverified" }
    }

    pub fn plain(&self) -> Value {
        json!({"scan_state": self.scan_state, "reason": self.reason, "bright_chromatic_pixels": self.bright_chromatic_pixels,
               "bright_chromatic_fraction": float(self.bright_chromatic_fraction), "resource": self.resource,
               "resource_reason": self.resource_reason})
    }
}

/// The icon the game draws on a selected, scanned rock: Water, Titanium or Tylium.
///
/// ore_icons.json holds each icon as 16 x 12 mean colours of the marker's box, from 23 saved
/// pictures (null where the background shows through). Left out in turn, each picture was 2-9 from
/// its own icon and 47 or more from every other one, unscanned and empty rocks included.
/// Live 2026-12-28: the colour counts below read no Tylium icon on a brown rock and few Titanium
/// ones, so the clicked blob's colour named the rock: Titanium was mined as Water, and Water under
/// Hatir's orange sky as Tylium.
fn ore_icon(crop: &RgbImage) -> Option<&'static str> {
    type Icon = Vec<Option<[f64; 3]>>;
    static ICONS: std::sync::LazyLock<Vec<(&'static str, Icon)>> = std::sync::LazyLock::new(|| {
        let mut icons: std::collections::HashMap<String, Icon> =
            serde_json::from_str(include_str!("ore_icons.json")).expect("ore_icons.json");
        ["Water", "Titanium", "Tylium"].into_iter().map(|name| (name, icons.remove(name).expect("an icon"))).collect()
    });
    let (w, h) = (crop.width(), crop.height());
    if w < 16 || h < 12 {
        return None;
    }
    let cells: Vec<[f64; 3]> = (0..12).flat_map(|j| (0..16).map(move |i| (i, j))).map(|(i, j)| {
        let (mut sum, mut count) = ([0.0; 3], 0.0);
        for y in j * h / 12..(j + 1) * h / 12 {
            for x in i * w / 16..(i + 1) * w / 16 {
                let p = crop.get_pixel(x, y).0;
                (0..3).for_each(|c| sum[c] += p[c] as f64);
                count += 1.0;
            }
        }
        sum.map(|s| s / count)
    }).collect();
    let far = |icon: &Icon| {
        let apart: Vec<f64> = icon.iter().zip(&cells).filter_map(|(icon, cell)| icon.as_ref()
            .map(|icon| (0..3).map(|c| (icon[c] - cell[c]).abs()).sum::<f64>() / 3.0)).collect();
        apart.iter().sum::<f64>() / apart.len() as f64
    };
    ICONS.iter().map(|(name, icon)| (*name, far(icon))).filter(|(_, far)| *far < 25.0)
        .min_by(|a, b| a.1.total_cmp(&b.1)).map(|(name, _)| name)
}

/// Read a verified texture-only ROI; never search arbitrary image areas.
///
/// `scaled_hud`: the frame was resampled from another size, where the measured
/// live 4K colours apply as well (on native frames they would overlap Titanium).
pub fn classify_selected_marker(image: &RgbImage, b: Box4, marker_location_verified: bool, scaled_hud: bool) -> MarkerClassification {
    if !marker_location_verified {
        return MarkerClassification::new("unknown", "selected_marker_location_unverified", 0, 0.0);
    }
    if !(0 <= b.0 && b.0 < b.2 && b.2 <= image.width() as i64) || !(0 <= b.1 && b.1 < b.3 && b.3 <= image.height() as i64)
        || !(32..=96).contains(&(b.2 - b.0)) || !(32..=96).contains(&(b.3 - b.1)) {
        return MarkerClassification::new("unknown", "unsupported_marker_geometry", 0, 0.0);
    }
    let crop = pil::crop(image, b.0, b.1, b.2, b.3);
    if let Some(resource) = ore_icon(&crop) {
        return MarkerClassification { scan_state: "scanned", reason: "ore_icon", bright_chromatic_pixels: 0,
            bright_chromatic_fraction: 0.0, resource: Some(resource), resource_reason: "ore_icon" };
    }
    // Measured 036-038 baselines contain up to 1,444 blue cursor-halo pixels;
    // all but one have value <= .65. Post-scan textures contain 684-1,147
    // bright chromatic pixels in 2,200-2,970 pixels. Keep an explicit gap.
    let mut pixels = 0;
    let names = ["Water", "Titanium", "Tylium", "empty"];
    let mut counts = [0usize; 4];
    let mut lit = [0usize; 3];
    let mut chromatic = 0;
    for p in crop.pixels() {
        let (hue, saturation, value) = colorsys_rgb_to_hsv(p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0);
        if 0.5 < hue && hue < 0.86 && saturation > 0.35 && value > 0.65 {
            pixels += 1;
        }
        // Native Water is cyan (.51-.59), Titanium violet-blue (.61-.69).
        // Keep a hue gap so blended/ambiguous colors are not named. Yellow
        // Tylium is dimmer; red barren textures are much darker still.
        if saturation > 0.35 {
            // Live 2026-12-28: the gold aiming ring on a rock in laser range has Tylium's native
            // colour, so a brown rock under it read as Tylium. On resampled frames it counts for nothing.
            if scaled_hud && 0.095 <= hue && hue < 0.18 {
                continue;
            }
            let mut resource = if 0.50 < hue && hue < 0.595 && value > 0.65 { Some(0) }
                else if 0.605 < hue && hue < 0.72 && value > 0.65 { Some(1) }
                else if 0.10 < hue && hue < 0.18 && value > 0.55 { Some(2) }
                else if (hue < 0.025 || hue > 0.975) && value > 0.25 { Some(3) } else { None };
            // Live 4K at Hatir the scanned rocks render darker and shifted:
            // orange Tylium .06-.08, deep-blue Water ~.606, magenta Titanium ~.83
            // (user-confirmed mapping). Unscanned brown rocks stay below .8 saturation.
            if resource.is_none() && scaled_hud && value > 0.3 {
                resource = if 0.045 < hue && hue < 0.095 && saturation > 0.8 && value > 0.45 { Some(2) }
                    else if 0.585 < hue && hue < 0.63 && saturation > 0.6 { Some(0) }
                    else if 0.80 < hue && hue < 0.87 && saturation > 0.5 { Some(1) } else { None };
                if let Some(r) = resource {
                    lit[r] += 1;
                }
            }
            if let Some(r) = resource {
                counts[r] += 1;
            }
            if resource.is_some() || value > 0.65 {
                chromatic += 1;
            }
        }
    }
    let area = (crop.width() * crop.height()) as f64;
    let fraction = pixels as f64 / area;
    let best = (0..4).fold(0, |best, i| if counts[i] > counts[best] { i } else { best });
    let count = counts[best];
    // A substantial dominant texture is required. Tiny distant red rocks,
    // health bars intruding at crop edges and mixed UI colors stay unknown.
    // The 4K bands are saturated colours no unscanned rock reaches, so a smaller
    // rock is enough when it dominates.
    let small = count >= 120 && (lit.get(best).copied().unwrap_or(0) as f64) >= 0.5 * count as f64;
    let bright = pixels >= 200 && fraction >= 0.20;
    if ((count >= 200 && count as f64 / area >= 0.20) || small) && count as f64 / chromatic.max(1) as f64 >= 0.75 {
        return MarkerClassification { scan_state: "scanned",
            reason: if bright { "measured_bright_scan_texture" } else { "measured_resource_scan_texture" },
            bright_chromatic_pixels: pixels, bright_chromatic_fraction: fraction, resource: Some(names[best]),
            resource_reason: "measured_selected_resource_color" };
    }
    if bright {
        return MarkerClassification::new("scanned", "measured_bright_scan_texture", pixels, fraction);
    }
    MarkerClassification::new("unknown", "scan_texture_unverified", pixels, fraction)
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedScanTransition {
    pub scan_state: &'static str,
    pub reason: String,
    pub before_image_reference: String,
    pub after_image_reference: String,
    pub resource: Option<String>,
}

/// Prove a visual transition for one uninterrupted local selected target.
///
/// Track continuity must come from the independent per-frame SelectionTracker,
/// including all selection/camera/ownership events. Probe delivery/HP equality
/// alone cannot construct this proof. No native input is emitted here.
pub fn verify_selected_scan_transition(before_image: &RgbImage, after_image: &RgbImage, before: &CandidateObservation,
                                       after: &CandidateObservation, before_track: &SelectionTrack,
                                       after_track: &SelectionTrack) -> SelectedScanTransition {
    let result = |state: &'static str, reason: &str| SelectedScanTransition {
        scan_state: state, reason: reason.into(), before_image_reference: before.image_reference.clone(),
        after_image_reference: after.image_reference.clone(), resource: None };
    if before.context != after.context || before.view_revision != after.view_revision
        || before_track.context != before.context || after_track.context != after.context
        || !before.selected || !after.selected
        || before_track.continuity != "confirmed" || after_track.continuity != "confirmed"
        || before_track.track_id != after_track.track_id
        || before_track.established_at != after_track.established_at
        || before_track.last_evidence_at != before.acquired_at
        || after_track.last_evidence_at != after.acquired_at
        || before.visual_signature != after.visual_signature
        || overlap(&before.box_, &after.box_) < 0.7 {
        return result("unknown", "selected_visual_continuity_unverified");
    }
    let elapsed = after.acquired_at - before.acquired_at;
    if after.acquisition_sequence <= before.acquisition_sequence || !(0.0 < elapsed && elapsed <= 12.0)
        || before.image_reference == after.image_reference {
        return result("unknown", "post_scan_image_not_newer");
    }
    match (before.distance, after.distance) {
        (Some(b), Some(a)) if (b - a).abs() <= 5.0 => {}
        _ => return result("unknown", "stationary_target_range_unverified"),
    }
    if before.scan_state != "unscanned" {
        return result("unknown", "unscanned_baseline_image_unverified");
    }
    if before_image.dimensions() != before.context.frame_size || after_image.dimensions() != after.context.frame_size {
        return result("unknown", "image_context_geometry_mismatch");
    }
    let tuple = |b: [i64; 4]| (b[0], b[1], b[2], b[3]);
    let baseline = classify_selected_marker(before_image, tuple(before.box_), true, false);
    let observed = classify_selected_marker(after_image, tuple(after.box_), true, false);
    if baseline.scan_state == "scanned" {
        return result("unknown", "baseline_already_has_scan_texture");
    }
    if observed.scan_state != "scanned" {
        return result("unknown", observed.reason);
    }
    result("scanned", "selected_scan_texture_transition_verified")
}

/// `selected-ore <picture>...`: the ore read on the selected rock of saved pictures.
pub fn main(argv: &[String]) -> Result<String, crate::exception::Exception> {
    let mut rows = Vec::new();
    for path in argv {
        let image = image::open(path).map_err(|e| crate::exception::Exception::new("ValueError", &format!("{path}: {e}")))?.to_rgb8();
        let scale = crate::hud_scale::detect_scale(&image).0.unwrap_or(image.height() as f64 / 1665.0);
        reset_phase();
        let started = std::time::Instant::now();
        let (marker, read, reason) = read_selected_marker(&image, true, Some(scale));
        let took = started.elapsed().as_millis();
        rows.push(match (marker, read) {
            (Some(b), Some(read)) => format!("{path}|{},{},{},{}|{}|{}|{took} ms", b.0, b.1, b.2, b.3, read.resource.unwrap_or("unread"), read.reason),
            _ => format!("{path}|no marker|{reason}|{took} ms"),
        });
    }
    Ok(rows.join("\n"))
}
