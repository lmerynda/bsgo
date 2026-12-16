//! Hostile markers in the game view, read at the measured HUD scale (`spectris_vision.py`;
//! weapon slots: weapon_slots).
//!
//! Hostile markers are the yellow distance labels ((166, 132, 40)) the game draws
//! under NPCs; the marker icon sits just above the label, and a click on it selects
//! the object. Labels inside HUD panels (weapon slots are a similar gold) are ignored.
//! The requested marker colour controls which labels are read.
//!
//! Deviations: Python's private helpers drop their leading underscore (`_labels` is
//! `labels`); a marker dict is a `Marker` whose `plain()` gives Python's dict; the colour
//! is a `Colour`; `diagnostics` is an optional map the counts are written into.

use crate::hud_scale::{DIGITS, FONT, ScaledFont};
use crate::np::{Mask, runs};
use crate::pyjson::round_int;
use image::RgbImage;
use serde_json::{Map, Value, json};

pub const LABEL_HEIGHT: (f64, f64) = (9., 18.); // native rows of a distance label's digits (16-17 measured)
pub const ICON_STRIP: (f64, f64) = (34., 10.); // native px searched above a label's top, and to each side of its centre
pub const ICON_PIXELS: usize = 40; // icon pixels there: 85-242 live and on fixtures; a selected target's,
                                   // in its red bracket, 12-27
/// Native px around a near object's icon: left and right of the label's left edge, and
/// from/to above its top.
pub const BRACKET_ICON: (f64, f64, f64, f64) = (11., 20., 50., 14.);
/// HUD widgets with gold or yellow in them, as (left, top, right, bottom) shares of the client.
pub const PANELS: [(f64, f64, f64, f64); 6] = [
    (0., 0., 0.26, 0.13),    // own ship and target cards
    (0.75, 0., 1., 0.35),    // assignments
    (0., 0.66, 0.30, 1.),    // chat
    (0.73, 0.6, 1., 1.),     // weapon slots and abilities
    (0., 0.96, 1., 1.),      // bottom ticker
    (0.27, 0., 0.72, 0.045), // top bar
];
/// Clicks there would press a HUD control: radar, throttle and its buttons.
pub const NO_CLICK: [(f64, f64, f64, f64); 2] = [(0.40, 0.78, 0.565, 1.), (0.555, 0.79, 0.62, 1.)];
/// The client's edges, as zero-width rectangles for `cut`: a label running off the screen is cut
/// too. Live in Hatir, an NPC's "3637" at the right edge read as 363 m and stopped a run.
pub const EDGES: [(f64, f64, f64, f64); 4] = [(0., 0., 0., 1.), (1., 0., 1., 1.), (0., 0., 1., 0.), (0., 1., 1., 1.)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Blue,
    Yellow,
    Red,
}

impl Colour {
    pub fn name(self) -> &'static str {
        match self {
            Colour::Blue => "blue",
            Colour::Yellow => "yellow",
            Colour::Red => "red",
        }
    }

    pub fn parse(name: &str) -> Option<Colour> {
        match name {
            "blue" => Some(Colour::Blue),
            "yellow" => Some(Colour::Yellow),
            "red" => Some(Colour::Red),
            _ => None,
        }
    }

    /// `COLOURS[colour]` on one pixel.
    pub fn text(self, p: [u8; 3]) -> bool {
        match self {
            Colour::Blue => blue(p),
            Colour::Yellow => yellow(p),
            Colour::Red => red(p),
        }
    }
}

/// A distance label: `all_labels` rows have neither colour nor label box, `colour_markers`
/// rows a colour, `hostile_markers` rows the label box.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub x: i64,
    pub y: i64,
    pub distance: i64,
    pub colour: Option<Colour>,
    pub label: Option<(i64, i64, i64, i64)>,
}

impl Marker {
    pub fn plain(&self) -> Value {
        let mut out = Map::new();
        out.insert("x".into(), json!(self.x));
        out.insert("y".into(), json!(self.y));
        out.insert("distance".into(), json!(self.distance));
        if let Some(colour) = self.colour {
            out.insert("colour".into(), json!(colour.name()));
        }
        if let Some((l, t, r, b)) = self.label {
            out.insert("label".into(), json!([l, t, r, b]));
        }
        Value::Object(out)
    }
}

fn channels(p: [u8; 3]) -> (f64, f64, f64) {
    (p[0] as f64, p[1] as f64, p[2] as f64)
}

pub fn yellow(p: [u8; 3]) -> bool {
    let (r, g, b) = channels(p);
    r > 110. && g > 85. && b < 0.45 * r && g > 0.68 * r && g < 0.92 * r
}

/// Blue marker text, (100, 134, 196) in live captures. A blue nebula is far dimmer
/// ((67, 82, 100) at its brightest) and does not match.
pub fn blue(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as i64, p[1] as i64, p[2] as i64);
    b > 160 && b > r + 60 && g > r + 15 && g < b - 30
}

/// Red marker text, (220, 70, 70) live: allied (Cylon) ships and players.
pub fn red(p: [u8; 3]) -> bool {
    let (r, g, b) = channels(p);
    r > 150. && g < 0.5 * r && b < 0.5 * r
}

pub fn gold_icon(p: [u8; 3]) -> bool {
    let (r, g, b) = channels(p);
    r > 45. && g > 0.55 * r && b < 0.6 * r && r - b > 25.
}

/// Faint blue triangles, (55, 59, 85) live in Gemino over a (40, 29, 41) purple sky.
pub fn blue_icon(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as i64, p[1] as i64, p[2] as i64);
    b > 55 && b - r > 15 && g >= r
}

/// `ICON_INK[colour]`: only yellow and blue markers have icons read.
fn icon_ink(colour: Colour) -> fn([u8; 3]) -> bool {
    match colour {
        Colour::Yellow => gold_icon,
        Colour::Blue => blue_icon,
        Colour::Red => panic!("KeyError: 'red'"),
    }
}

/// `f(rgb)` over the whole image.
pub fn image_mask(rgb: &RgbImage, f: impl Fn([u8; 3]) -> bool) -> Mask {
    Mask { width: rgb.width() as usize, height: rgb.height() as usize, data: rgb.pixels().map(|p| f(p.0)).collect() }
}

/// (count, centre) of icon-ink pixels in `rgb[y0:y1, x0:x1]`.
fn ink(rgb: &RgbImage, colour: Colour, x0: i64, y0: i64, x1: i64, y1: i64) -> (usize, Option<(f64, f64)>) {
    let test = icon_ink(colour);
    let (x1, y1) = (x1.min(rgb.width() as i64), y1.min(rgb.height() as i64));
    let (mut count, mut sx, mut sy) = (0usize, 0f64, 0f64);
    for y in y0..y1 {
        for x in x0..x1 {
            if test(rgb.get_pixel(x as u32, y as u32).0) {
                count += 1;
                sx += (x - x0) as f64;
                sy += (y - y0) as f64;
            }
        }
    }
    (count, (count > 0).then(|| (x0 as f64 + sx / count as f64, y0 as f64 + sy / count as f64)))
}

/// (count, centre) of a marker icon's gold pixels in the strip above a label whose
/// digits start at row `top`. Live, faint outlined triangles ((60, 48, 15)) sat a little
/// lower than a fixed 22 native px and two drones in range were never clicked. The
/// selected target's icon sits in its red bracket and scores low: it is selected already.
fn icon(rgb: &RgbImage, x: i64, top: i64, scale: f64, colour: Colour) -> (usize, Option<(f64, f64)>) {
    let (above, side) = ((ICON_STRIP.0 * scale) as i64, (ICON_STRIP.1 * scale) as i64);
    let (y0, x0) = ((top - above).max(0), (x - side).max(0));
    ink(rgb, colour, x0, y0, x + side, y0.max(top - 1))
}

/// (count, centre, selected) of the icon of a near object, drawn in a gold bracket around
/// it: the icon sits in the bracket's top-left corner, up and left of the label, which
/// starts right of the bracket's chamfer. Live in Spectris, two platforms at 1.7-1.8 km and
/// a drone at 2.1 km in brackets were never clicked and the farm idled. The selected
/// target's bracket carries a red hull bar and crosshair (343 red px live, 0-24
/// unselected): it scores 0, as it is selected already.
fn bracket_icon(rgb: &RgbImage, left: i64, top: i64, scale: f64, colour: Colour) -> (usize, Option<(f64, f64)>, bool) {
    let (out, inside, high, low) = ((BRACKET_ICON.0 * scale) as i64, (BRACKET_ICON.1 * scale) as i64,
                                    (BRACKET_ICON.2 * scale) as i64, (BRACKET_ICON.3 * scale) as i64);
    let (y0, y1) = ((top - (75. * scale) as i64).max(0), top.min(rgb.height() as i64));
    let (x0, x1) = ((left - out).max(0), (left + (90. * scale) as i64).min(rgb.width() as i64));
    let mut reds = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            reds += red(rgb.get_pixel(x as u32, y as u32).0) as usize;
        }
    }
    if reds > 100 {
        return (0, None, true);
    }
    let (count, centre) = ink(rgb, colour, (left - out).max(0), (top - high).max(0), left + inside, (top - low).max(0));
    (count, centre, false)
}

/// `np.flatnonzero(values)`.
fn nonzero(values: &[bool]) -> Vec<usize> {
    values.iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect()
}

type Glyph = (char, i64, i64, i64, i64); // (char, left, top, right, bottom)
pub type Label = (i64, i64, i64, i64, i64); // (left, top, right, bottom, number)

fn add(part: &[Glyph], found: &mut Vec<Label>) {
    let text: String = part.iter().map(|g| g.0).collect();
    if (3..=5).contains(&text.len()) && !text.starts_with('0') {
        found.push((part[0].1, part.iter().map(|g| g.2).min().unwrap(), part[part.len() - 1].3,
                    part.iter().map(|g| g.4).max().unwrap(), text.parse().unwrap()));
    }
}

fn flush(run: &mut Vec<Glyph>, spoiled_run: &mut bool, found: &mut Vec<Label>) {
    if *spoiled_run {
        run.clear();
        *spoiled_run = false;
        return;
    }
    if (6..=10).contains(&run.len()) {
        // Two labels touching ("2532" right against "2467"): split at the widest gap.
        let mut cut = 1;
        for i in 2..run.len() {
            if run[i].1 - run[i - 1].3 > run[cut].1 - run[cut - 1].3 {
                cut = i;
            }
        }
        add(&run[..cut], found);
        add(&run[cut..], found);
    } else {
        add(run, found);
    }
    run.clear();
}

/// One glyph, or two where neighbouring labels touch (wider than any digit).
fn pieces(mask: &Mask, left: usize, right: usize) -> Vec<(usize, usize, bool)> {
    let part = mask.columns(left, right);
    let rows = nonzero(&part.any_rows());
    if (right - left) as f64 > (0.85 * (rows[rows.len() - 1] + 1 - rows[0]) as f64).max(6.) {
        let inside = part.column_counts();
        let third = (right - left) / 3;
        let window = &inside[third..2 * third];
        let at = (0..window.len()).fold(0, |best, i| if window[i] < window[best] { i } else { best });
        let cut = left + third + at;
        return vec![(left, cut, false), (cut + 1, right, true)];
    }
    vec![(left, right, false)]
}

/// Runs of 3-5 digits in one band of yellow, as [(left, top, right, bottom, number)].
///
/// Names and brackets read as non-digits and break a run, so a label beside
/// other yellow still counts on its own. A run with a glyph of digit height that
/// reads as no digit right before or after it is dropped, not cut short: live, a
/// rock against the last digit of "3915" left "391", and a threat stop for an
/// enemy at 391 m.
pub fn labels(mask: &Mask, scale: f64, font: &ScaledFont) -> Vec<Label> {
    let mut found = Vec::new();
    let mut run: Vec<Glyph> = Vec::new();
    let (mut spoiled_run, mut spoiled_right): (bool, Option<i64>) = (false, None);
    for (start, end) in runs(&mask.any_columns()) {
        for (left, right, touching) in pieces(mask, start, end) {
            let rows = nonzero(&mask.columns(left, right).any_rows());
            if rows.is_empty() {
                continue;
            }
            let (top, bottom) = (rows[0], rows[rows.len() - 1] + 1);
            let glyph = mask.slice(top, bottom, left, right);
            if (glyph.height as f64) < LABEL_HEIGHT.0 * scale {
                continue; // a speck beside the digits
            }
            // Any digit will do: the label's renderings vary (a 3 scored nearer an 8), and the
            // value is only reported. Letters of names still miss every digit.
            let short = glyph.height as f64 <= LABEL_HEIGHT.1 * scale;
            let char = if short { font.classify(&glyph, DIGITS, 0.) } else { None };
            let digit = char.is_some_and(|c| c.is_ascii_digit());
            let (left, right) = (left as i64, right as i64);
            let far = |run: &Vec<Glyph>| (left - run[run.len() - 1].3) as f64;
            if !digit && short {
                // A spoiled glyph against a run: the number it belongs to cannot be read whole.
                if !run.is_empty() && far(&run) <= 8. * scale {
                    spoiled_run = true;
                }
                spoiled_right = Some(right);
            }
            // The second half of a split glyph starts the touching label.
            if !digit || touching || (!run.is_empty() && far(&run) > 8. * scale) {
                flush(&mut run, &mut spoiled_run, &mut found);
            }
            if let (true, Some(c)) = (digit, char) {
                if run.is_empty() && spoiled_right.is_some_and(|r| (left - r) as f64 <= 8. * scale) {
                    spoiled_run = true;
                }
                run.push((c, left, top as i64, right, bottom as i64));
            }
        }
    }
    flush(&mut run, &mut spoiled_run, &mut found);
    found
}

/// Whether a label box ends within `gap` px of a masked rectangle (shares of the client):
/// its digits may run on under the HUD, so the number read is cut (a "4392" read as "392").
pub fn cut(b: (i64, i64, i64, i64), rects: &[(f64, f64, f64, f64)], size: (usize, usize), gap: f64) -> bool {
    let (left, top, right, bottom) = (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64);
    let (width, height) = (size.0 as f64, size.1 as f64);
    rects.iter().any(|&(l, t, r, bt)| {
        let (l, t, r, bt) = (l * width, t * height, r * width, bt * height);
        top < bt + gap && bottom > t - gap && left < r + gap && right > l - gap
    })
}

/// Whether label-coloured pixels (any marker colour) touch `box`: within 8 native px
/// beside it or 4 above and below (live: 71-76 around cut readings, 0 around a lone label).
pub fn crowded(text: &Mask, b: (i64, i64, i64, i64), scale: f64, limit: i64) -> bool {
    let (left, top, right, bottom) = b;
    let (side, edge) = ((8. * scale) as i64, (4. * scale) as i64);
    let around = text.slice((top - edge).max(0) as usize, (bottom + edge) as usize,
                            (left - side).max(0) as usize, (right + side) as usize).count();
    around as i64 - text.slice(top as usize, bottom as usize, left as usize, right as usize).count() as i64 > limit
}

/// Bands of rows holding the colour (labels at about the same height share one), each with
/// its labels: [(band top, labels)].
fn bands(mask: &Mask, scale: f64, font: &ScaledFont) -> Vec<(i64, Vec<Label>)> {
    runs(&mask.any_rows()).into_iter()
        .filter(|(top, bottom)| ((bottom - top) as f64) >= LABEL_HEIGHT.0 * scale)
        .map(|(top, bottom)| (top as i64, labels(&mask.rows(top, bottom), scale, font)))
        .collect()
}

/// `mask[int(top * h):int(bottom * h), int(left * w):int(right * w)] = False` per rectangle.
/// The chat box at this HUD factor, as a fraction rectangle: the combat log's box with a line's
/// room above it. Its top line sits above the fixed 0.66 at a HUD of 1.0: live 2026-12-15 in
/// Hatir, "Sector Update: 227 Gemino upgraded to Level 1" read as a blue enemy at 227 m.
fn chat(image: &RgbImage, scale: f64) -> (f64, f64, f64, f64) {
    let k = crate::combat_log::factor(image, Some(scale));
    let (_, top, right, _) = crate::combat_log::LOG_BOX;
    let (width, height) = (image.width() as f64, image.height() as f64);
    (0., (1. - (top + 60.) * k / height).max(0.), (right * k / width).min(1.), 1.)
}

fn clear(mask: &mut Mask, rects: &[(f64, f64, f64, f64)]) {
    let (width, height) = (mask.width as f64, mask.height as f64);
    for &(left, top, right, bottom) in rects {
        mask.fill((top * height) as usize, (bottom * height) as usize, (left * width) as usize, (right * width) as usize, false);
    }
}

fn centre(top: i64, label: &Label) -> (i64, i64) {
    let (left, label_top, right, label_bottom, _) = *label;
    (((left + right) as f64 / 2.) as i64, (top as f64 + (label_top + label_bottom) as f64 / 2.) as i64)
}

/// Every distance label of `colour`, HUD panels included: [{"x", "y", "distance"}], (x, y) the
/// label's centre, nearest first. Live after a beacon jump the outpost's "443" sat against the
/// chat panel, where colour_markers drops labels.
pub fn all_labels(image: &RgbImage, scale: f64, colour: Colour, font: Option<&ScaledFont>) -> Vec<Marker> {
    let font = font.unwrap_or(&FONT);
    let mask = image_mask(image, |p| colour.text(p));
    let mut found = Vec::new();
    for (top, read) in bands(&mask, scale, font) {
        for label in read {
            let (x, y) = centre(top, &label);
            found.push(Marker { x, y, distance: label.4, colour: None, label: None });
        }
    }
    found.sort_by_key(|m| m.distance);
    found
}

/// Distance labels of one marker colour ("blue", "yellow", "red") outside the HUD panels and
/// controls: [{"x", "y", "distance", "colour"}], (x, y) the label's centre. Which colour is
/// friend or foe is factions.rs's.
pub fn colour_markers(image: &RgbImage, scale: f64, colour: Colour, font: Option<&ScaledFont>) -> Vec<Marker> {
    let font = font.unwrap_or(&FONT);
    let (width, height) = (image.width() as usize, image.height() as usize);
    let mut mask = image_mask(image, |p| colour.text(p));
    // The radar and throttle controls too: live in Spectris, a blue there stopped the farm for a
    // "player at 392 m" nobody could see.
    let masked: Vec<_> = PANELS.iter().chain(&NO_CLICK).copied().chain([chat(image, scale)]).collect();
    clear(&mut mask, &masked);
    let edged: Vec<_> = masked.iter().chain(&EDGES).copied().collect();
    let mut found = Vec::new();
    let mut text: Option<Mask> = None;
    for (top, read) in bands(&mask, scale, font) {
        for label in read {
            let b = (label.0, top + label.1, label.2, top + label.3);
            if cut(b, &edged, (width, height), 8. * scale) {
                continue;
            }
            if label.4 < 1000 {
                // Three digits among other labels are a longer number partly covered: live, in a
                // cluster of players at 3.7-4.3 km, "3758" read 375 and "3967" read 967.
                let text = text.get_or_insert_with(|| image_mask(image, |p| blue(p) || yellow(p) || red(p)));
                if crowded(text, b, scale, 20) {
                    continue;
                }
            }
            let (x, y) = centre(top, &label);
            found.push(Marker { x, y, distance: label.4, colour: Some(colour), label: None });
        }
    }
    found
}

/// Distance labels of `colour` (yellow NPCs; blue where the farm hunts Colonial NPCs)
/// outside the HUD panels, nearest the screen centre first.
///
/// Each is {"x", "y"} (the marker icon above the label, where a click selects
/// the object), the label box and its distance in metres. Only labels that
/// read as a number count, so yellow names are skipped. When supplied,
/// `diagnostics` receives the counts of numeric reads and their rejections.
pub fn hostile_markers(image: &RgbImage, scale: f64, font: Option<&ScaledFont>, colour: Colour,
                       diagnostics: Option<&mut Map<String, Value>>) -> Vec<Marker> {
    let font = font.unwrap_or(&FONT);
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (w, h) = (width as f64, height as f64);
    let mut mask = image_mask(image, |p| colour.text(p));
    let masked: Vec<_> = PANELS.iter().copied().chain([chat(image, scale)]).collect();
    clear(&mut mask, &masked);
    let edged: Vec<_> = masked.iter().chain(&EDGES).copied().collect();
    let mut found = Vec::new();
    let (mut labels_read, mut clipped_at_hud, mut icon_missing, mut selected_bracket, mut no_click_zone) = (0, 0, 0, 0, 0);
    for (top, read) in bands(&mask, scale, font) {
        for (left, label_top, right, label_bottom, distance) in read {
            labels_read += 1;
            let b = (left, top + label_top, right, top + label_bottom);
            if cut(b, &edged, (width, height), 8. * scale) {
                clipped_at_hud += 1;
                continue;
            }
            let (mut count, mut at) = icon(image, round_int((left + right) as f64 / 2.), top + label_top, scale, colour);
            if count < ICON_PIXELS {
                let (c, near, selected) = bracket_icon(image, left, top + label_top, scale, colour);
                if selected {
                    selected_bracket += 1;
                    continue;
                }
                (count, at) = (c, near);
            }
            let Some((x, y)) = at.filter(|_| count >= ICON_PIXELS) else {
                icon_missing += 1;
                continue; // no marker icon there: a click would land on empty space and turn the ship
            };
            if NO_CLICK.iter().any(|&(l, t, r, bt)| l * w <= x && x < r * w && t * h <= y && y < bt * h) {
                no_click_zone += 1;
                continue;
            }
            found.push(Marker { x: round_int(x), y: round_int(y), distance, colour: None, label: Some(b) });
        }
    }
    let key = |m: &Marker| (m.x as f64 - w / 2.).powi(2) + (m.y as f64 - h / 2.).powi(2);
    found.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap());
    if let Some(diagnostics) = diagnostics {
        for (name, count) in [("labels_read", labels_read), ("clipped_at_hud", clipped_at_hud), ("icon_missing", icon_missing),
                              ("selected_bracket", selected_bracket), ("no_click_zone", no_click_zone)] {
            diagnostics.insert(name.into(), json!(count));
        }
    }
    found
}
