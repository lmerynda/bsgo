//! Read the upper-left HUD when it is the native large HUD at another scale (`hud_scale.py`).
//!
//! Measured 2026-10-25 at a 3840 x 2160 client: the own-ship card, the squad panel
//! and the selected-target card are the native 2560 x 1440 large HUD scaled by
//! 1.2975 from the client's top-left corner. Bar left edges, both squad columns,
//! the row pitch and the target card all agree within a pixel, so one factor maps
//! every native box. The factor depends on the in-game HUD setting as well as the
//! client size, so it is measured from each image rather than assumed.
//!
//! Scale: the HP (red) and energy/shield (teal) bars of the HUD cards are solid
//! bands whose fill always starts at their left end. Their left/top corners sit at
//! fixed native points (own card, squad rows, target card). The own card, present
//! whenever the ship is in space, gives a rough factor; the other corners are
//! looked for where it puts them, and their left edges (within a pixel; tops move
//! with the text) refine it by least squares.
//!
//! Text: characters are cut out by column and each is matched against reference
//! rasters of the same character (scaled-hud-font.json, measured at several HUD
//! sizes). Glyph and references are both shrunk onto one small grey grid first, so
//! one alphabet reads any HUD size. Three brightness thresholds must agree.
//! Numbers are matched against digits only and titles against letters only, since
//! O/0, S/5 and I/1 look alike. Titles are small caps: the first letter is taller.
//!
//! Deviations: results are JSON maps in Python's key order; the tracker's context is any
//! `PartialEq + Clone` type; `ScaledFont::new` takes the font path or the shipped one.

use crate::hud_reader::{Box4, white};
use crate::np::{Mask, runs};
use crate::pil::{self, Filter, Plane};
use crate::pyjson::{float, round_int, round_to};
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub const ROW_PITCH: f64 = 120.25; // native squad card pitch
pub const COLUMN_OFFSET: i64 = 490; // native distance between the two squad columns
pub const BAR_HEIGHT: f64 = 17.; // native bar band height, rows
pub const SCALES: (f64, f64) = (0.6, 2.4);
pub const MIN_RUN: usize = 24; // px: shortest bar row accepted at any scale
pub const THRESHOLDS: [u8; 3] = [140, 160, 180];
pub const DIGITS: &str = "0123456789/%";

// Native target-card boxes (large-HUD profile), scaled per image.
pub const CARD_HP_TEXT: Box4 = (919, 86, 1091, 108);
pub const CARD_SHIELD_TEXT: Box4 = (919, 108, 1091, 130);
pub const CARD_DISTANCE: Box4 = (828, 156, 922, 179);
pub const CARD_DISTANCE_CENTER: f64 = 875.;
pub const CARD_TITLE: Box4 = (838, 62, 1000, 81); // at 0.866 the first letter starts on 842
pub const CARD_BAR: Box4 = (922, 93, 1086, 106); // red HP bar fill rows, full width
pub const CARD_SHIELD_BAR: Box4 = (922, 113, 1086, 126); // teal shield bar fill rows, full width
pub const BAR_AGREEMENT: f64 = 0.08; // |bar fill - text ratio| accepted

/// A native top-left corner of a bar fill.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub colour: &'static str,
    pub x: i64,
    pub y: f64,
    pub name: String,
}

/// Native top-left corners of bar fills: red cards, teal cards, then the target card's red and teal.
pub static ANCHORS: LazyLock<Vec<Anchor>> = LazyLock::new(|| {
    let mut anchors = Vec::new();
    for (colour, x, y) in [("red", 120, 91.), ("teal", 121, 111.)] {
        for c in 0..2 {
            for r in 0..5 {
                anchors.push(Anchor { colour, x: x + COLUMN_OFFSET * c, y: y + ROW_PITCH * r as f64, name: format!("card{c}{r}") });
            }
        }
    }
    anchors.push(Anchor { colour: "red", x: 922, y: 91., name: "target".into() });
    anchors.push(Anchor { colour: "teal", x: 922, y: 111., name: "target".into() });
    anchors
});

fn teal_corner(x: i64, y: f64) -> bool {
    ANCHORS.iter().any(|a| a.colour == "teal" && a.x == x && a.y == y)
}

/// A found bar: (colour, left, top, bottom).
pub type Bar = (&'static str, i64, i64, i64);

/// `rgb[y0:y1, x0:x1]` as numpy slices it (clamped, never padded).
pub fn window(rgb: &RgbImage, x0: i64, y0: i64, x1: i64, y1: i64) -> RgbImage {
    let (w, h) = (rgb.width() as i64, rgb.height() as i64);
    let (x1, y1) = (x1.clamp(0, w), y1.clamp(0, h));
    let (x0, y0) = (x0.clamp(0, x1), y0.clamp(0, y1));
    pil::crop(rgb, x0, y0, x1, y1)
}

fn pixel(rgb: &RgbImage, x: usize, y: usize) -> [i16; 3] {
    rgb.get_pixel(x as u32, y as u32).0.map(i16::from)
}

/// Bar fills. Red is loose so the bar's highlight row and the pinkish edges of
/// its white text stay inside the band; geometry rejects other red.
pub fn colour_masks(rgb: &RgbImage) -> [(&'static str, Mask); 2] {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    [("red", Mask::from_fn(w, h, |x, y| { let [r, g, b] = pixel(rgb, x, y); r >= 90 && r >= g + 40 && r >= b + 30 })),
     ("teal", Mask::from_fn(w, h, |x, y| { let [r, g, b] = pixel(rgb, x, y); b >= r + 50 && g >= r + 40 && g >= 80 }))]
}

/// The red fill alone. Live 2026-12-23 in Hatir, a red glare behind the card's translucent border
/// passed the loose red, so the bar seemed to start at the card's edge and the scale stayed
/// unconfirmed for 56 s. There the border had r - g up to 56, the fill 100 and more.
fn fill_mask(rgb: &RgbImage) -> Mask {
    Mask::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| { let [r, g, b] = pixel(rgb, x, y); r >= 90 && r >= g + 80 && r >= b + 60 })
}

/// Solid horizontal bands per colour: (colour, left, top, bottom).
///
/// A red bar may be listed twice, by the loose red and by the fill's own.
/// The bar's white value text counts as bar, so it cannot split the band; a
/// run must still start with three bar-coloured pixels.
pub fn find_bars(rgb: &RgbImage) -> Vec<Bar> {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let text = Mask::from_fn(w, h, |x, y| {
        let p = pixel(rgb, x, y);
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        lo >= 140 && hi - lo < 65
    });
    // (colour, first left, top, bottom, lefts)
    let mut found: Vec<(&'static str, i64, i64, i64, Vec<i64>)> = Vec::new();
    for (colour, mask) in colour_masks(rgb).into_iter().chain([("red", fill_mask(rgb))]) {
        if w + 1 <= MIN_RUN {
            continue;
        }
        let width = w - MIN_RUN + 1;
        let mut bands: Vec<(i64, i64, i64, Vec<i64>)> = Vec::new();
        let mut row = None;
        for y in 0..h {
            let joined: Vec<u32> = (0..w).map(|x| (mask.get(y, x) || text.get(y, x)) as u32).collect();
            let mut sums = vec![0u32; w + 1];
            for x in 0..w {
                sums[x + 1] = sums[x] + joined[x];
            }
            for x in 0..width {
                // Run starts: bar colour begins here (a bright translucent card over a
                // bright background can look like text), the first three pixels are
                // bar-coloured and the next MIN_RUN are bar or text.
                let full = sums[x + MIN_RUN] - sums[x] == MIN_RUN as u32;
                let coloured = mask.get(y, x) && mask.get(y, x + 1) && mask.get(y, x + 2);
                let begins = x == 0 || !mask.get(y, x - 1);
                if !(full && coloured && begins) {
                    continue;
                }
                let (y, left) = (y as i64, x as i64);
                // Group starts into bands: the left edge may wander a few pixels and a
                // few rows may drop out where the text or a glow touches the edge.
                if row != Some(y) {
                    let (closed, open): (Vec<_>, Vec<_>) = bands.into_iter().partition(|band| band.2 < y - 4);
                    found.extend(closed.into_iter().map(|(l, t, b, lefts)| (colour, l, t, b, lefts)));
                    bands = open;
                    row = Some(y);
                }
                match bands.iter_mut().find(|band| (band.0 - left).abs() <= 3 && band.2 < y) {
                    None => bands.push((left, y, y, vec![left])),
                    Some(band) => {
                        band.2 = y;
                        band.3.push(left);
                    }
                }
            }
        }
        found.extend(bands.into_iter().map(|(l, t, b, lefts)| (colour, l, t, b, lefts)));
    }
    found.into_iter().filter(|(_, _, top, bottom, lefts)| bottom - top >= 5 && lefts.len() as f64 >= 0.6 * (bottom - top + 1) as f64)
        .map(|(colour, _, top, bottom, lefts)| {
            (colour, crate::cv::median(&lefts.iter().map(|&l| l as f64).collect::<Vec<_>>()) as i64, top, bottom)
        }).collect()
}

/// Does a found bar have the anchor's colour, corner and band height at `scale`?
pub fn fits(bar: &Bar, anchor: &Anchor, scale: f64, slack: f64) -> bool {
    let (colour, left, top, bottom) = *bar;
    colour == anchor.colour && (left as f64 - anchor.x as f64 * scale).abs() <= slack
        && (top as f64 - anchor.y * scale).abs() <= slack
        && ((bottom - top + 1) as f64 / scale - BAR_HEIGHT).abs() <= 4.0
}

/// Searched only to name a HUD outside SCALES: live 2026-11-26 the game's UI Scale was at 50%,
/// the HUD measured 0.54 and the panel said nothing clearer than "Fresh stopped scene required".
pub const OUTSIDE: (f64, f64) = (0.3, 3.5);

fn evidence(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// The HUD factor relative to the native large HUD, with its evidence, or a reason.
///
/// A rough factor comes from the own card's bars, searched in the corner; each
/// other anchor is then looked for in a small window around where that factor
/// puts it, and all corners found refine the factor. A card found only outside
/// SCALES is reported as hud_too_small / hud_too_large with its `measured` factor.
pub fn detect_scale(image: &RgbImage) -> (Option<f64>, Map<String, Value>) {
    let (scale, found) = detect(image, SCALES);
    if scale.is_none() && found["reason"] == "own_ship_card_not_found" {
        let (wide, _) = detect(image, OUTSIDE);
        if let Some(wide) = wide && !(SCALES.0..=SCALES.1).contains(&wide) {
            return (None, evidence(&[("reason", json!(if wide < SCALES.0 { "hud_too_small" } else { "hud_too_large" })),
                                     ("measured", float(wide))]));
        }
    }
    (scale, found)
}

/// A bar near `anchor` at `scale` in the window around it: (left, top) of the nearest, image pixels.
fn anchor_bar(rgb: &RgbImage, anchor: &Anchor, scale: f64, slack: f64, top_margin: Option<f64>) -> Option<(i64, i64)> {
    let (x, y) = (anchor.x as f64 * scale, anchor.y * scale);
    let b = match top_margin {
        None => (round_int(x - slack - 2.0).max(0), round_int(y - slack - 2.0).max(0),
                 round_int(x + slack + MIN_RUN as f64 + 4.0), round_int(y + slack + (BAR_HEIGHT + 6.0) * scale)),
        Some(margin) => (round_int(x - slack - 2.0).max(0), round_int(y - margin).max(0),
                         round_int(x + slack + MIN_RUN as f64 + 4.0), round_int(y + margin + (BAR_HEIGHT + 6.0) * scale)),
    };
    let found: Vec<Bar> = find_bars(&window(rgb, b.0, b.1, b.2, b.3)).into_iter().filter(|bar| bar.1 > 0)
        .map(|(c, left, top, bottom)| (c, left + b.0, top + b.1, bottom + b.1))
        .filter(|bar| fits(bar, anchor, scale, slack)).collect();
    let key = |bar: &Bar| match top_margin {
        None => (bar.1 as f64 - x).abs() + (bar.2 as f64 - y).abs(),
        Some(_) => (bar.1 as f64 - x).abs(),
    };
    found.iter().fold(None::<&Bar>, |best, bar| match best {
        Some(b) if key(b) <= key(bar) => Some(b),
        _ => Some(bar),
    }).map(|bar| (bar.1, bar.2))
}

fn detect(image: &RgbImage, scales: (f64, f64)) -> (Option<f64>, Map<String, Value>) {
    let corner = window(image, 0, 0, round_int(320.0 * scales.1), round_int(150.0 * scales.1));
    let own = find_bars(&corner);
    let mut guesses = Vec::new();
    for bar in &own {
        for anchor in ANCHORS.iter().filter(|a| a.name == "card00") {
            let (sx, sy) = (bar.1 as f64 / anchor.x as f64, bar.2 as f64 / anchor.y);
            if bar.0 == anchor.colour && scales.0 <= sx && sx <= scales.1 && (sx - sy).abs() <= 0.03 * sx
                && fits(bar, anchor, (sx + sy) / 2.0, 3.0) {
                guesses.push((sx + sy) / 2.0);
            }
        }
    }
    if guesses.is_empty() {
        return (None, evidence(&[("reason", json!("own_ship_card_not_found")), ("bars", json!(own.len()))]));
    }
    let mut rounded: Vec<f64> = guesses.iter().map(|g| round_to(*g, 3)).collect();
    rounded.sort_by(|a, b| a.partial_cmp(b).unwrap());
    rounded.dedup();
    // (x, y, ax, ay, name)
    let mut best: Option<(f64, Vec<(i64, i64, i64, f64, String)>)> = None;
    for guess in rounded {
        let mut matched = Vec::new();
        for anchor in ANCHORS.iter() {
            let slack = 3.0 + 0.012 * (anchor.x as f64).max(anchor.y) * guess;
            if let Some((left, top)) = anchor_bar(image, anchor, guess, slack, None) {
                matched.push((left, top, anchor.x, anchor.y, anchor.name.clone()));
            }
        }
        if best.as_ref().is_none_or(|b| matched.len() > b.1.len()) {
            best = Some((guess, matched));
        }
    }
    let (_, mut matched) = best.unwrap();
    // Two bars must agree (solo, the own card's red and teal ones).
    if !matched.iter().any(|m| m.4 == "card00") || matched.len() < 2 {
        return (None, evidence(&[("reason", json!("own_ship_card_not_found")), ("bars", json!(own.len())), ("matched", json!(matched.len()))]));
    }
    let own_pair = matched.iter().filter(|m| m.4 == "card00").count() == 2;
    // Teal edges are crisp on any background; the loose red picks up a pink
    // backdrop, so a card's red bar is fitted only while its teal bar is empty.
    let teal: Vec<String> = matched.iter().filter(|m| teal_corner(m.2, m.3)).map(|m| m.4.clone()).collect();
    matched.retain(|m| teal_corner(m.2, m.3) || !teal.contains(&m.4));
    let scale = loop {
        if !matched.iter().any(|m| m.4 == "card00") {
            return (None, evidence(&[("reason", json!("own_ship_card_not_found")), ("bars", json!(own.len())), ("matched", json!(matched.len()))]));
        }
        // Least squares through the origin over the left edges, which sit within
        // a pixel; band tops move a few rows with the text and fill, so they only
        // have to agree loosely.
        let numerator: i64 = matched.iter().map(|m| m.2 * m.0).sum();
        let denominator: i64 = matched.iter().map(|m| m.2 * m.2).sum();
        let scale = numerator as f64 / denominator as f64;
        let errors: Vec<f64> = matched.iter().map(|&(x, y, ax, ay, _)| {
            let ax = ax as f64;
            ((x as f64 - ax * scale).abs() - 1.5 - 0.002 * ax * scale).max((y as f64 - ay * scale).abs() - 4.5 - 0.004 * ay * scale)
        }).collect();
        let worst = (0..errors.len()).fold(0, |w, i| if errors[i] > errors[w] { i } else { w });
        if errors[worst] <= 0.0 {
            break scale;
        }
        if matched.len() <= 3 {
            if own_pair && matched.iter().any(|m| m.4 != "card00") {
                // The own card's two bars agree; a corner or two beside them that do not are scenery
                // (Hatir's red nebula where a squad card would be, live 2026-12-23).
                matched.retain(|m| m.4 == "card00");
                continue;
            }
            return (None, evidence(&[("reason", json!("hud_bars_inconsistent")), ("excess", float(round_to(errors[worst], 2)))]));
        }
        matched.remove(worst); // one stray corner (scenery, a glow) does not veto the rest
    };
    // Reach: the farthest native x fitted; the factor's error shrinks with it.
    let mut anchors: Vec<String> = matched.iter().map(|m| m.4.clone()).collect();
    anchors.sort();
    anchors.dedup();
    (Some(round_to(scale, 4)), evidence(&[("reason", Value::Null), ("anchors", json!(anchors)), ("corners", json!(matched.len())),
                                         ("reach", json!(matched.iter().map(|m| m.2).max().unwrap()))]))
}

pub fn scaled(b: Box4, scale: f64) -> Box4 {
    let at = |v: i64| round_int(v as f64 * scale);
    (at(b.0), at(b.1), at(b.2), at(b.3))
}

/// `mask` without 8-connected blobs of `limit` pixels or fewer (stars).
///
/// With `gap`, pixels up to that many empty pixels apart count as one blob: at a HUD of
/// 0.76 (1920 x 1080, 2026-11-24) the hull's thin slash broke into dots a row apart, each
/// small enough to be taken for a star, and the hull read "71477147".
pub fn despeckle(mask: &Mask, limit: i64, gap: usize) -> Mask {
    let grouped = if gap > 0 { crate::cv::dilate(&mask.data, mask.width, mask.height, 2 * gap + 1, 2 * gap + 1) } else { mask.data.clone() };
    let components = crate::cv::connected_components(&grouped, mask.width, mask.height, 8);
    if components.count <= 1 {
        return mask.clone();
    }
    let mut area = vec![0i64; components.count]; // the blob's own pixels, not the dilation
    for (i, &on) in mask.data.iter().enumerate() {
        if on {
            area[components.labels[i] as usize] += 1;
        }
    }
    let keep: Vec<bool> = area.iter().enumerate().map(|(i, &a)| i > 0 && a > limit).collect();
    Mask { width: mask.width, height: mask.height,
           data: mask.data.iter().zip(&components.labels).map(|(&on, &label)| on && keep[label as usize]).collect() }
}

/// `mask` without the 8-connected blobs that touch its border.
pub fn clear_edges(mask: &Mask) -> Mask {
    let components = crate::cv::connected_components(&mask.data, mask.width, mask.height, 8);
    let keep: Vec<bool> = components.stats.iter().enumerate().map(|(i, s)| {
        i > 0 && s.left > 0 && s.top > 0 && s.left + s.width < mask.width && s.top + s.height < mask.height
    }).collect();
    Mask { width: mask.width, height: mask.height, data: components.labels.iter().map(|&l| keep[l as usize]).collect() }
}

/// Column-separated glyphs [(left, raster)] inside `box`, or None if text touches its edge.
pub fn glyph_pieces(image: &RgbImage, b: Box4, threshold: u8, scale: f64) -> Option<Vec<(usize, Mask)>> {
    mask_pieces(&white(image, b, threshold), scale, 0)
}

/// Text masks of `box`, one per strategy, for white HUD text on any background:
/// - brightness thresholds (white text on dark space);
/// - brightness above the local background, a median of the surroundings (text on a
///   bright but even backdrop, such as a nebula);
/// - bright and colourless (white text before a blue nebula), and near-white (before a
///   sunlit tinted rock).
pub fn text_masks(image: &RgbImage, b: Box4, scale: f64) -> Vec<Mask> {
    let mut masks: Vec<Mask> = THRESHOLDS.iter().map(|&t| white(image, b, t)).collect();
    let pad = (20.0 * scale) as i64;
    let around = pil::crop(image, b.0 - pad, b.1 - pad, b.2 + pad, b.3 + pad);
    let background = pil::median_filter(&pil::convert_l(&around), 2 * ((6.0 * scale) as usize / 2) + 1);
    let aw = around.width() as usize;
    let (width, height) = ((b.2 - b.0).max(0) as usize, (b.3 - b.1).max(0) as usize);
    let pad = pad as usize;
    let inner = |f: &dyn Fn([i16; 3], usize) -> bool| Mask::from_fn(width.min(aw.saturating_sub(pad)), height.min((around.height() as usize).saturating_sub(pad)),
        |x, y| f(pixel(&around, x + pad, y + pad), (y + pad) * aw + x + pad));
    for step in [35.0, 55.0] {
        masks.push(inner(&|p, i| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0 - background.data[i] as f64 > step));
    }
    let spread = |p: [i16; 3]| (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
    masks.push(inner(&|p, _| { let (lo, hi) = spread(p); lo > 175 && hi - lo < 18 }));
    // Near-white and colourless: live in Hatir, a sunlit beige rock behind the card took every
    // other mask but the one above, and the title needs two that agree.
    masks.push(inner(&|p, _| { let (lo, hi) = spread(p); lo > 210 && hi - lo < 12 }));
    masks
}

/// Column-separated glyphs [(left, raster)] of a text mask, or None if text touches its edge.
///
/// Stars are removed first: blobs of up to 5 native pixels (8 at 4K); the thin
/// slash can break into pieces of about a dozen. With `gap` 1, for "current/max" text, a
/// one-pixel gap does not split a glyph.
pub fn mask_pieces(mask: &Mask, scale: f64, gap: usize) -> Option<Vec<(usize, Mask)>> {
    let mask = despeckle(mask, round_int(5.0 * scale * scale), gap);
    let (h, w) = mask.shape();
    if h > 0 && w > 0 && (mask.slice(0, 1, 0, w).any() || mask.slice(h - 1, h, 0, w).any()
                          || mask.slice(0, h, 0, 1).any() || mask.slice(0, h, w - 1, w).any()) {
        return None;
    }
    let mut found = Vec::new();
    for (left, right) in runs(&mask.any_columns()) {
        // A star above or below a letter is a separate block of rows: keep the tallest.
        let rows: Vec<usize> = mask.slice(0, h, left, right).any_rows().iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
        let mut blocks: Vec<Vec<usize>> = vec![vec![rows[0]]];
        for pair in rows.windows(2) {
            if pair[1] - pair[0] > 1 + gap {
                blocks.push(Vec::new());
            }
            blocks.last_mut().unwrap().push(pair[1]);
        }
        let block = blocks.iter().fold(&blocks[0], |best, b| if b.len() > best.len() { b } else { best });
        let glyph = mask.slice(block[0], block[block.len() - 1] + 1, left, right);
        // Stars beside the text are specks, far shorter than any glyph (9 native rows).
        if glyph.count() as f64 > 3.0 * scale * scale && glyph.height as f64 >= 5.0 * scale {
            found.push((left, glyph));
        }
    }
    Some(found)
}

pub const GRID: (usize, usize) = (8, 12); // (w, h) every glyph and reference is shrunk onto before comparing
pub const GRID_ERROR: f64 = 0.18; // mean grey difference accepted for the best character
pub const GRID_MARGIN: f64 = 0.03; // ... which must beat the runner-up by this much

fn grid(mask: &Mask) -> Vec<f64> {
    let plane = Plane::from_mask(mask.width, mask.height, &mask.data);
    pil::resize(&plane, GRID.0, GRID.1, Filter::Bilinear).data.iter().map(|&v| v as f64 / 255.0).collect()
}

pub struct ScaledFont {
    pub name: String,
    pub scale: f64,
    /// (char, grid, width / height)
    pub glyphs: Vec<(char, Vec<f64>, f64)>,
}

pub fn font_path() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets").join("scaled-hud-font.json")
}

impl ScaledFont {
    pub fn new(path: Option<&Path>) -> Result<Self, String> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(font_path);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        // Each raster keeps the scale it was measured at; every measured raster, whatever
        // its HUD size, is one more sample of its character.
        let mut sets = vec![&data["glyphs"]];
        if let Some(extra) = data.get("sets").and_then(Value::as_array) {
            sets.extend(extra.iter().map(|set| &set["glyphs"]));
        }
        let mut glyphs = Vec::new();
        for set in sets {
            for (char, variants) in set.as_object().ok_or("glyphs must be a mapping")? {
                for rows in variants.as_array().ok_or("variants must be a list")? {
                    let rows: Vec<&str> = rows.as_array().ok_or("raster must be a list")?.iter().map(|r| r.as_str().unwrap_or("")).collect();
                    let mask = Mask::from_rows(&rows, '1');
                    glyphs.push((char.chars().next().ok_or("empty character")?, grid(&mask), rows[0].chars().count() as f64 / rows.len() as f64));
                }
            }
        }
        Ok(ScaledFont { name: data["name"].as_str().unwrap_or("").into(), scale: data["scale"].as_f64().unwrap_or(f64::NAN), glyphs })
    }

    /// The glyph's character from `alphabet`, or None when it is not clearly one.
    ///
    /// Shapes are compared on the shared grid, and the width-to-height proportion must
    /// agree. `margin` 0 takes the best match even when a runner-up is as close.
    pub fn classify(&self, glyph: &Mask, alphabet: &str, margin: f64) -> Option<char> {
        let (shape, aspect) = (grid(glyph), glyph.width as f64 / glyph.height as f64);
        let mut scores: Vec<(char, f64)> = Vec::new();
        for (char, raster, proportion) in &self.glyphs {
            if !alphabet.contains(*char) || (aspect - proportion).abs() > 0.25 + 0.2 * proportion {
                continue;
            }
            let differences: Vec<f64> = shape.iter().zip(raster).map(|(a, b)| (a - b).abs()).collect();
            let error = crate::np::mean(&differences);
            match scores.iter_mut().find(|(c, _)| c == char) {
                Some(entry) => entry.1 = error.min(entry.1),
                None => scores.push((*char, error.min(1.0))),
            }
        }
        let mut ranked: Vec<(f64, char)> = scores.into_iter().map(|(c, e)| (e, c)).collect();
        ranked.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if ranked.is_empty() || ranked[0].0 > GRID_ERROR || (ranked.len() > 1 && ranked[1].0 - ranked[0].0 < margin) {
            return None;
        }
        Some(ranked[0].1)
    }

    /// Text in `box` read the same by two or more strategies (text_masks), or None.
    /// `gap` 1 for "current/max" text (mask_pieces). `clear`: scenery touching the box's
    /// edge is dropped (clear_edges) instead of voiding the strategy.
    pub fn text(&self, image: &RgbImage, b: Box4, scale: f64, alphabet: &str, gap: usize, clear: bool) -> Option<String> {
        let mut readings: Vec<String> = Vec::new();
        for mask in text_masks(image, b, scale) {
            let mask = if clear { clear_edges(&mask) } else { mask };
            let Some(found) = mask_pieces(&mask, scale, gap).filter(|f| !f.is_empty()) else { continue };
            let chars: Option<String> = found.iter().map(|(_, glyph)| self.classify(glyph, alphabet, GRID_MARGIN)).collect();
            if let Some(chars) = chars {
                readings.push(chars);
            }
        }
        let count = |text: &str| readings.iter().filter(|r| *r == text).count();
        // A thin slash drops out of the brightness masks first: the same digits
        // without it back the reading with it.
        for reading in &readings {
            if reading.contains('/') && count(reading) + count(&reading.replace('/', "")) >= 2 {
                return Some(reading.clone());
            }
        }
        readings.iter().find(|r| count(r) >= 2).cloned()
    }
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit())
}

pub fn number(text: Option<&str>) -> Option<i64> {
    let text = text?;
    (is_digits(text) && (text.len() == 1 || !text.starts_with('0')) && text.len() <= 6).then(|| text.parse().unwrap())
}

/// 'current/max' or 'NN%' as (current, maximum, unit), or None.
pub fn ratio(text: Option<&str>) -> Option<(i64, i64, &'static str)> {
    let text = text.filter(|t| !t.is_empty())?;
    if text.ends_with('%') && text.matches('%').count() == 1 {
        let value = number(Some(&text[..text.len() - 1]))?;
        return (value <= 100).then_some((value, 100, "percent"));
    }
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    let (current, maximum) = (number(Some(parts[0]))?, number(Some(parts[1]))?);
    (maximum > 0 && current <= maximum).then_some((current, maximum, "points"))
}

/// Filled fraction of a red bar: the rightmost column bright red in a quarter of its rows.
pub fn bar_fill(image: &RgbImage, b: Box4) -> Option<f64> {
    let rgb = pil::crop(image, b.0, b.1, b.2, b.3);
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let filled: Vec<bool> = (0..w).map(|x| {
        let count = (0..h).filter(|&y| { let [r, g, b] = pixel(&rgb, x, y); r >= 130 && r >= 2 * g + 20 && r >= 2 * b + 10 }).count();
        count as f64 / h as f64 >= 0.25
    }).collect();
    if !filled.iter().take(3).any(|&v| v) {
        return if filled.iter().any(|&v| v) { None } else { Some(0.0) };
    }
    let last = filled.iter().rposition(|&v| v).unwrap();
    Some(round_to((last + 1) as f64 / filled.len() as f64, 3))
}

/// `box` narrowed to the bar it holds text on, or unchanged when no bar is found.
///
/// Bar pixels are coloured (the fill) or dark (the empty part); its digits are
/// white. Live, a bright asteroid behind the target card put white rock inside
/// the text boxes, which voided two of the three thresholds.
pub fn inside_bar(image: &RgbImage, b: Box4) -> Box4 {
    let rgb = pil::crop(image, b.0, b.1, b.2, b.3);
    let interior = Mask::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| {
        let p = pixel(&rgb, x, y);
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        hi - lo > 50 || hi < 70
    });
    let rows: Vec<usize> = interior.row_counts().iter().enumerate()
        .filter(|&(_, &n)| n as f64 / interior.width as f64 >= 0.5).map(|(i, _)| i).collect();
    if rows.len() < 4 {
        return b;
    }
    let band = interior.slice(rows[0], rows[rows.len() - 1] + 1, 0, interior.width);
    let columns: Vec<usize> = band.column_counts().iter().enumerate()
        .filter(|&(_, &n)| n as f64 / band.height as f64 >= 0.4).map(|(i, _)| i).collect();
    if columns.len() < 4 {
        return b;
    }
    // Sideways only: the digits fill most of the bar's height, so a box cut to the
    // bar's rows touches them; above and below the bar the box was clear.
    (b.0 + columns[0] as i64, b.1, b.0 + columns[columns.len() - 1] as i64 + 1, b.3)
}

/// Fraction of the shield bar's columns teal in a quarter of their rows.
pub fn shield_fill(image: &RgbImage, b: Box4) -> f64 {
    let [_, (_, teal)] = colour_masks(&pil::crop(image, b.0, b.1, b.2, b.3));
    let counts = teal.column_counts();
    let teal_columns = counts.iter().filter(|&&n| n as f64 / teal.height as f64 >= 0.25).count();
    teal_columns as f64 / counts.len() as f64
}

/// The selected object is an asteroid by its world label: one ASTEROID label with the
/// red selection bar, which the game draws on the selected object only. For a card whose
/// title is lost on bright scenery (live 2026-12-13: Hatir's sunlit planetoid behind the
/// card; the label under the rock stood on dark space).
pub fn asteroid_label(image: &RgbImage, scale: f64) -> bool {
    let (found, _, _) = crate::selected_scan_vision::read_selected_marker(image, true, Some(scale));
    found.is_some()
}

pub fn shifted(b: Box4, scale: f64, dx: i64) -> Box4 {
    let (left, top, right, bottom) = scaled(b, scale);
    (left + dx, top, right + dx, bottom)
}

pub static FONT: LazyLock<ScaledFont> = LazyLock::new(|| ScaledFont::new(None).expect("shipped scaled-hud-font.json"));

/// The selected-target card at a measured HUD scale.
pub struct ScaledCardReader {
    pub font: &'static ScaledFont,
}

impl Default for ScaledCardReader {
    fn default() -> Self {
        ScaledCardReader { font: &FONT }
    }
}

impl ScaledCardReader {
    /// Horizontal correction from the card's own bar edge (teal, else red), or 0.
    ///
    /// The card sits 922 native px from the origin, where a solo factor can be
    /// several pixels off; its bars' left edges are exact.
    pub fn offset(image: &RgbImage, scale: f64) -> i64 {
        for anchor in ANCHORS.iter().rev().filter(|a| a.name == "target") {
            let slack = 3.0 + 0.012 * anchor.x as f64 * scale;
            if let Some((left, _)) = anchor_bar(image, anchor, scale, slack, Some(6.0)) {
                return round_int(left as f64 - anchor.x as f64 * scale);
            }
        }
        0
    }

    /// The card title is ASTEROID: eight letters, at least seven read in place, by
    /// two or more text strategies (text_masks).
    pub fn asteroid_title(&self, image: &RgbImage, scale: f64, dx: i64) -> bool {
        let mut agree = 0;
        let b = shifted(CARD_TITLE, scale, dx);
        for mask in text_masks(image, b, scale) {
            // The box is wide enough for longer names: scenery reaching into it from the
            // side is dropped rather than voiding the read.
            let Some(found) = mask_pieces(&clear_edges(&mask), scale, 0) else { continue };
            if found.len() == 7 || found.len() == 8 {
                let chars: Vec<Option<char>> = found.iter().map(|(_, glyph)| self.font.classify(glyph, "ASTEROID", GRID_MARGIN)).collect();
                // Or its first six: scenery from the right spoils the I and D first.
                let in_place = chars.iter().zip("ASTEROID".chars()).filter(|(c, want)| **c == Some(*want)).count();
                let first_six: String = chars.iter().take(6).map(|c| c.map_or("None".to_string(), |c| c.to_string())).collect();
                agree += (in_place >= 7 || first_six == "ASTERO") as u32;
            }
        }
        agree >= 2
    }

    /// Text on a card bar: in the box narrowed to the bar first (bright scenery
    /// beside the bar), else in the box as measured, else in the narrowed box with the
    /// scenery that touches its edges dropped. Live 2026-12-13 in Hatir, the sunlit
    /// planetoid behind the translucent card lit the rows above the bar, only one
    /// strategy read the HP, and no click of a pass counted as selecting a rock.
    /// A digit cut off at the edge leaves a ratio the bar's fill rejects (read).
    pub fn bar_text(&self, image: &RgbImage, b: Box4, scale: f64) -> Option<String> {
        let narrowed = inside_bar(image, b);
        (if narrowed != b { self.font.text(image, narrowed, scale, DIGITS, 1, false) } else { None })
            .filter(|t| !t.is_empty())
            .or_else(|| self.font.text(image, b, scale, DIGITS, 1, false).filter(|t| !t.is_empty()))
            .or_else(|| self.font.text(image, narrowed, scale, DIGITS, 1, true))
    }

    pub fn read(&self, image: &RgbImage, scale: f64) -> Map<String, Value> {
        let mut result = Map::new();
        for name in ["present", "kind", "current_hp", "max_hp", "shield_current", "shield_max", "distance", "hp_unit", "hp_fill"] {
            result.insert(name.into(), Value::Null);
        }
        result.insert("reason".into(), json!("selected_target_card_unverified"));
        result.insert("display_only".into(), json!(true));
        result.insert("profile".into(), json!("scaled-target-card"));
        result.insert("hud_scale".into(), float(scale));
        let dx = Self::offset(image, scale);
        let mut hp = ratio(self.bar_text(image, shifted(CARD_HP_TEXT, scale, dx), scale).as_deref());
        let shield = ratio(self.bar_text(image, shifted(CARD_SHIELD_TEXT, scale, dx), scale).as_deref());
        let fill = bar_fill(image, shifted(CARD_BAR, scale, dx));
        if let (Some(h), Some(f)) = (hp, fill) && (f - h.0 as f64 / h.1 as f64).abs() > BAR_AGREEMENT {
            hp = None; // the text and the bar disagree: a misread or a stale overlay
        }
        let b = shifted(CARD_DISTANCE, scale, dx);
        let mut distance = number(self.font.text(image, b, scale, DIGITS, 0, false).as_deref());
        if distance.is_some() {
            let found = glyph_pieces(image, b, 160, scale).unwrap_or_default();
            if let (Some(first), Some(last)) = (found.first(), found.last()) {
                let center = b.0 as f64 + (first.0 + last.0 + last.1.width) as f64 / 2.0;
                if (center - CARD_DISTANCE_CENTER * scale - dx as f64).abs() > 3.0 * scale {
                    distance = None;
                }
            }
        }
        let fill_value = fill.map_or(Value::Null, float);
        if hp.is_none() && distance.is_none() {
            result.insert("hp_fill".into(), fill_value);
            return result;
        }
        // Asteroids carry no shield: the label search (up to .8 s) runs only for a card whose
        // shield bar holds no teal (NPC cards measured .87-.95 filled, asteroid cards 0).
        let asteroid = self.asteroid_title(image, scale, dx)
            || (hp.is_some() && shield_fill(image, shifted(CARD_SHIELD_BAR, scale, dx)) < 0.05 && asteroid_label(image, scale));
        let kind = if asteroid { json!("asteroid") } else { Value::Null };
        for (name, value) in [("present", json!(true)), ("kind", kind),
                              ("current_hp", json!(hp.map(|h| h.0))), ("max_hp", json!(hp.map(|h| h.1))),
                              ("hp_unit", json!(hp.map(|h| h.2))), ("hp_fill", fill_value),
                              ("shield_current", json!(shield.map(|s| s.0))), ("shield_max", json!(shield.map(|s| s.1))),
                              ("distance", json!(distance)), ("card_offset", json!(dx)), ("reason", Value::Null)] {
            result.insert(name.into(), value);
        }
        result
    }
}

struct TrackerState<C> {
    context: Option<C>,
    history: Vec<(f64, i64)>,
    pending: Vec<(f64, i64)>,
    shown: Option<(bool, Option<f64>)>,
}

/// The HUD factor for one capture context, confirmed across frames.
///
/// Confirmed after REQUIRED detections within CHANGE of each other. The
/// published factor is the median of the recent detections that reached
/// farthest from the origin. REQUIRED detections that agree with each other and
/// lie more than CHANGE away mean the HUD setting changed and replace the factor;
/// a single one changes nothing, nor do frames without a HUD (loading, docked).
pub struct HudScaleTracker<C> {
    state: Mutex<TrackerState<C>>,
}

impl<C: PartialEq + Clone> Default for HudScaleTracker<C> {
    fn default() -> Self {
        HudScaleTracker { state: Mutex::new(TrackerState { context: None, history: Vec::new(), pending: Vec::new(), shown: None }) }
    }
}

impl<C: PartialEq + Clone> HudScaleTracker<C> {
    pub const REQUIRED: usize = 3;
    pub const KEEP: usize = 15;
    pub const CHANGE: f64 = 0.02;

    pub fn reset(&self) {
        let mut state = self.state.lock().unwrap();
        state.context = None;
        state.history.clear();
        state.pending.clear();
        state.shown = None;
    }

    pub fn update(&self, image: &RgbImage, context: Option<C>) -> Map<String, Value> {
        let (scale, evidence) = detect_scale(image);
        self.record(scale, &evidence, context)
    }

    pub fn record(&self, scale: Option<f64>, evidence: &Map<String, Value>, context: Option<C>) -> Map<String, Value> {
        let mut state = self.state.lock().unwrap();
        if context != state.context {
            state.context = context;
            state.history.clear();
            state.pending.clear();
        }
        if let Some(scale) = scale {
            let detection = (scale, evidence["reach"].as_i64().expect("a detection's reach"));
            if !state.history.is_empty()
                && (scale - crate::cv::median(&state.history.iter().map(|h| h.0).collect::<Vec<_>>())).abs() > Self::CHANGE {
                // One odd frame keeps the factor; REQUIRED agreeing frames at another are a new HUD
                // setting. Live 2026-12-13 in Hatir, one frame matched a squad corner in scenery and
                // measured 0.65 against 0.7028: starting over left the HUD unread and ended a scan pass.
                state.pending.retain(|p| (p.0 - scale).abs() <= Self::CHANGE);
                state.pending.push(detection);
                if state.pending.len() >= Self::REQUIRED {
                    state.history = std::mem::take(&mut state.pending);
                }
            } else {
                state.pending.clear();
                state.history.push(detection);
                let excess = state.history.len().saturating_sub(Self::KEEP);
                state.history.drain(..excess);
            }
        }
        let confirmed = state.history.len() >= Self::REQUIRED;
        let reach = state.history.iter().map(|h| h.1).max();
        let best: Vec<f64> = state.history.iter().filter(|h| Some(h.1) == reach).map(|h| h.0).collect();
        let published = confirmed.then(|| round_to(crate::cv::median(&best), 4));
        let status = if confirmed { "confirmed" } else if !state.history.is_empty() { "confirming" } else { "unverified" };
        let shown = state.shown;
        if (confirmed || shown.is_some()) && shown.is_none_or(|s| confirmed != s.0
                || (confirmed && (published.unwrap() - s.1.unwrap_or(f64::NAN)).abs() > 0.005)) {
            // Confirmed, changed or lost: once per change (event_log), never per frame.
            crate::event_log::emit("observation", "hud_scale", None, json!({
                "scale": published.map(float), "previous": shown.and_then(|s| s.1).map(float), "status": status}));
            state.shown = Some((confirmed, published));
        } else if shown.is_none() {
            state.shown = Some((confirmed, published));
        }
        let mut out = Map::new();
        out.insert("scale".into(), published.map_or(Value::Null, float));
        out.insert("status".into(), json!(status));
        out.insert("reason".into(), if confirmed { Value::Null } else {
            evidence.get("reason").filter(|r| r.as_str().is_some_and(|r| !r.is_empty())).cloned().unwrap_or(json!("hud_scale_confirming"))
        });
        out.insert("measured".into(), if confirmed { Value::Null } else { evidence.get("measured").cloned().unwrap_or(Value::Null) });
        out.insert("frame_scale".into(), scale.map_or(Value::Null, float));
        out.insert("detections".into(), json!(state.history.len()));
        out.insert("reach".into(), json!(reach));
        out.insert("required".into(), json!(Self::REQUIRED));
        out.insert("anchors".into(), evidence.get("anchors").cloned().unwrap_or(Value::Null));
        out
    }
}

// The speed readout is centred at the bottom of the client and scales from there.
pub const SPEED_BOX: Box4 = (1370, 1058, 1467, 1095); // native, generous around speed_box
pub const SPEED_DIGIT: (f64, f64) = (21., 13.); // native digit cell, rows x columns
/// Lit segments (a top, b upper right, c lower right, d bottom, e lower left, f upper left, g middle).
pub const SEGMENTS: [(&str, char); 13] = [
    ("abcdef", '0'), ("bc", '1'), ("abdeg", '2'), ("abcdg", '3'), ("bcfg", '4'), ("acdfg", '5'), ("acdefg", '6'),
    ("cdefg", '6'), ("abc", '7'), ("abcf", '7'), ("abcdefg", '8'), ("abcdfg", '9'), ("abcfg", '9')];

/// A native box anchored at the client's bottom centre, in image pixels.
pub fn bottom_centre(b: Box4, scale: f64, size: (u32, u32)) -> Box4 {
    let (width, height) = (size.0 as f64, size.1 as f64);
    (round_int(width / 2.0 + (b.0 - 1280) as f64 * scale), round_int(height - (1440 - b.1) as f64 * scale),
     round_int(width / 2.0 + (b.2 - 1280) as f64 * scale), round_int(height - (1440 - b.3) as f64 * scale))
}

/// The digit a seven-segment cell shows, or None.
///
/// Every segment must be clearly on or clearly off; a segment half covered by
/// other text or scenery makes the digit unknown rather than another digit.
pub fn seven_segment(cell: &Mask) -> Option<char> {
    let (h, w) = (cell.height as f64, cell.width as f64);
    let regions = [('a', (0., 0.12), (0.3, 0.7)), ('b', (0.18, 0.4), (0.78, 1.)), ('c', (0.6, 0.82), (0.78, 1.)),
                   ('d', (0.88, 1.), (0.3, 0.7)), ('e', (0.6, 0.82), (0., 0.22)), ('f', (0.18, 0.4), (0., 0.22)),
                   ('g', (0.44, 0.56), (0.3, 0.7))];
    let mut lit = String::new();
    for (name, rows, cols) in regions {
        let (r0, c0) = ((rows.0 * h) as usize, (cols.0 * w) as usize);
        let part = cell.slice(r0, (r0 + 1).max((rows.1 * h) as usize), c0, (c0 + 1).max((cols.1 * w) as usize));
        let ink = part.count() as f64 / part.data.len() as f64;
        if 0.15 < ink && ink < 0.6 {
            return None;
        }
        if ink >= 0.6 {
            lit.push(name);
        }
    }
    SEGMENTS.iter().find(|(segments, _)| *segments == lit).map(|(_, digit)| *digit)
}

fn speed_value(text: &str) -> Option<f64> {
    let (whole, tenth) = text.split_once('.')?;
    if tenth.chars().count() != 1 || whole.is_empty() || whole.chars().count() > 3 || (whole.chars().count() > 1 && whole.starts_with('0')) {
        return None;
    }
    text.parse().ok()
}

/// 'DD.D' from a white mask of the readout, or None.
pub fn read_speed_mask(mask: &Mask, scale: f64) -> Option<f64> {
    let (h, w) = mask.shape();
    if h == 0 || w == 0 {
        return None;
    }
    if mask.slice(0, 1, 0, w).any() || mask.slice(h - 1, h, 0, w).any() || mask.slice(0, h, 0, 1).any() || mask.slice(0, h, w - 1, w).any() {
        return None;
    }
    let (height, width) = (SPEED_DIGIT.0 * scale, SPEED_DIGIT.1 * scale);
    let pieces = runs(&mask.any_columns());
    let rows: Vec<usize> = mask.any_rows().iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
    if pieces.is_empty() || rows.is_empty() {
        return None;
    }
    let (top, bottom) = (rows[0], rows[rows.len() - 1] + 1);
    if ((bottom - top) as f64 - height).abs() > 1.5 + 0.05 * height {
        return None;
    }
    let mut text = String::new();
    for (left, right) in pieces {
        let first = mask.slice(0, h, left, right).any_rows().iter().position(|&v| v).unwrap();
        if (right - left) as f64 <= 0.4 * width && (first as f64 - top as f64) >= 0.6 * height {
            text.push('.'); // the decimal dot sits on the baseline
            continue;
        }
        if (right - left) as f64 > width + 2.0 {
            return None; // touching digits or scenery
        }
        let cell = mask.slice(top, bottom, (right as i64 - round_int(width)).max(0) as usize, right); // a narrow 1 is right-aligned
        text.push(seven_segment(&cell)?);
    }
    speed_value(&text)
}

/// 'DD.D' out of a mask with scenery in it, or None: only the band of rows the digits'
/// height holds the most ink in, read from the right up to the first piece that is no digit.
pub fn read_speed_scenery(mask: &Mask, scale: f64) -> Option<f64> {
    let (height, width) = (SPEED_DIGIT.0 * scale, SPEED_DIGIT.1 * scale);
    let rows = mask.row_counts();
    let span = round_int(height).max(0) as usize;
    if rows.len() < span {
        return None;
    }
    let ink: Vec<f64> = (0..=rows.len() - span).map(|i| rows[i..i + span].iter().sum::<usize>() as f64).collect();
    let top = (0..ink.len()).fold(0, |best, i| if ink[i] > ink[best] { i } else { best });
    let mut band = Mask::new(mask.width, mask.height);
    for y in top.saturating_sub(1)..(top + span + 1).min(mask.height) {
        for x in 0..mask.width {
            band.set(y, x, mask.get(y, x));
        }
    }
    let mut pieces = runs(&band.any_columns());
    pieces.reverse();
    let mut text = String::new();
    for (left, right) in pieces {
        let ys: Vec<usize> = band.slice(0, band.height, left, right).any_rows().iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
        let (first, last) = (ys[0], ys[ys.len() - 1]);
        let tall = ((last + 1 - first) as f64 - height).abs() <= 1.5 + 0.05 * height;
        if !text.contains('.') && !text.is_empty() && (right - left) as f64 <= 0.4 * width && (first as f64 - top as f64) >= 0.6 * height {
            text.insert(0, '.');
            continue;
        }
        let digit = if tall && (right - left) as f64 <= width + 2.0 {
            seven_segment(&band.slice(first, last + 1, (right as i64 - round_int(width)).max(0) as usize, right))
        } else { None };
        match digit {
            None if text.is_empty() => continue, // scenery right of the number
            None => break,                       // scenery left of it: the number ended
            Some(d) => text.insert(0, d),
        }
    }
    speed_value(&text)
}

/// Speed from the bottom-centre readout, agreed by two or more masks, or None.
pub fn read_speed(image: &RgbImage, scale: f64) -> Option<f64> {
    let b = bottom_centre(SPEED_BOX, scale, image.dimensions());
    // Stars behind the readout are specks; live, over a bright nebula they stretched the digits'
    // height at two of the three thresholds and the speed read as unreadable while stopped.
    let rgb = pil::crop(image, b.0, b.1, b.2, b.3);
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let spread = |x: usize, y: usize| { let p = pixel(&rgb, x, y); (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2])) };
    // 120 as well: at HUD scale 1.01 (2026-11-22) the digits draw as thin outlines.
    let mut masks: Vec<Mask> = [120, 140, 160, 180].iter().map(|&t| white(image, b, t)).collect();
    masks.push(Mask::from_fn(w, h, |x, y| { let (lo, hi) = spread(x, y); lo > 210 && hi - lo < 12 }));
    masks.push(Mask::from_fn(w, h, |x, y| { let (lo, hi) = spread(x, y); lo > 175 && hi - lo < 18 }));
    let readings: Vec<f64> = masks.iter().filter_map(|mask| {
        let mask = despeckle(mask, round_int(5.0 * scale * scale), 0);
        read_speed_mask(&mask, scale).or_else(|| read_speed_scenery(&mask, scale))
    }).collect();
    readings.iter().copied().find(|v| readings.iter().filter(|r| *r == v).count() >= 2)
}

pub const OWN_HULL_TEXT: Box4 = (118, 86, 290, 108); // native own-card HP bar text
pub const OWN_ENERGY_TEXT: Box4 = (118, 108, 290, 130);
pub const CARD_PORTRAIT: Box4 = (840, 84, 912, 158);

/// The fields the native large-HUD reader gives the mining routines, at a measured scale.
///
/// Same names and meanings: `asteroid_selected` is a classification (False
/// with no card or another card); target HP, identity and portrait exist only
/// for an asteroid; numbers are None when unreadable.
#[derive(Default)]
pub struct ScaledHudReader {
    pub card: ScaledCardReader,
}

impl ScaledHudReader {
    pub fn font(&self) -> &'static ScaledFont {
        self.card.font
    }

    pub fn read(&self, image: &RgbImage, scale: f64) -> Map<String, Value> {
        let font = self.font();
        let hull = ratio(font.text(image, scaled(OWN_HULL_TEXT, scale), scale, DIGITS, 1, false).as_deref()).filter(|r| r.2 == "points");
        let energy = ratio(font.text(image, scaled(OWN_ENERGY_TEXT, scale), scale, DIGITS, 1, false).as_deref()).filter(|r| r.2 == "points");
        let mut result = self.target(image, scale);
        result.insert("speed".into(), read_speed(image, scale).map_or(Value::Null, float));
        result.insert("hull_current".into(), json!(hull.map(|h| h.0)));
        result.insert("hull_max".into(), json!(hull.map(|h| h.1)));
        result.insert("energy_current".into(), json!(energy.map(|e| e.0)));
        result.insert("energy_max".into(), json!(energy.map(|e| e.1)));
        result.insert("hud_scale".into(), float(scale));
        result
    }

    /// The selected target's fields alone (the native reader's fallback reads only these).
    pub fn target(&self, image: &RgbImage, scale: f64) -> Map<String, Value> {
        let card = self.card.read(image, scale);
        let asteroid = card["present"] == true && card["kind"] == "asteroid";
        let points = asteroid && card["hp_unit"] == "points";
        let mut portrait = Value::Null;
        if asteroid {
            let b = shifted(CARD_PORTRAIT, scale, card["card_offset"].as_i64().unwrap());
            portrait = json!(pil::gray_resized(&pil::crop(image, b.0, b.1, b.2, b.3), 12, 12).data.iter().map(|v| v / 32).collect::<Vec<_>>());
        }
        let maximum = if points { card["max_hp"].as_i64() } else { None };
        let mut distance = card["distance"].as_i64();
        if asteroid && distance.is_none() {
            // The card's range on bright scenery: the range under the rock's bracket instead.
            let (b, _, _) = crate::selected_scan_vision::read_selected_marker(image, true, Some(scale));
            distance = b.and_then(|b| crate::selected_scan_vision::read_label_distance(image, b, scale, self.font()));
        }
        let mut out = Map::new();
        out.insert("distance".into(), json!(distance));
        out.insert("asteroid_selected".into(), json!(asteroid));
        out.insert("target_max_hp".into(), json!(maximum));
        out.insert("target_current_hp".into(), if points { card["current_hp"].clone() } else { Value::Null });
        out.insert("target_identity".into(), json!(maximum.map(|m| format!("asteroid:hp:{m}"))));
        out.insert("target_portrait".into(), portrait);
        out.insert("card".into(), Value::Object(card));
        out
    }
}
