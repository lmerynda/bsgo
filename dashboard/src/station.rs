//! The outpost: docked or in space, the DOCK button, the hangar, COMMAND and UNDOCK (`station.py`).
//!
//! Measured live in 51 Bonamist (2026-11-24, 2560 x 1440 fullscreen, HUD factor 0.865):
//! - In flight, within ~700 m of the outpost, a DOCK button sits at the top centre.
//! - Docked, a bar of five red buttons (Hangar, Ship Customization, Item Shop, Ship Repair,
//!   Dradis Contact) runs along the bottom middle and UNDOCK sits at the top centre. In flight
//!   the bottom middle is the radar and space: the bar's red share reads 0.68-0.87 docked and
//!   under 0.06 on 58 flight frames. The galaxy map is red everywhere, so it is ruled out first.
//! - The hangar panel: ship thumbnails in two rows, the chosen ship's name under its picture,
//!   COMMAND under that, then "Do you really want to command this ship? Ok / Cancel".
//! - After a ship change UNDOCK counts down ~29 s; arrival shows "Perform any action to enter
//!   the sector (will enter sector in 10 seconds)".
//!
//! Places are HUD units (pixels / the HUD factor): `CENTRE` from the screen's centre, `TOP` from
//! its top centre, `BOTTOM` from its bottom centre.
//!
//! Deviation: anchors are the `Anchor` enum (Python: the strings "CENTRE", "TOP", "BOTTOM").

use crate::galaxy_map::map_shown;
use crate::hud_scale::detect_scale;
use crate::np::pairwise_sum_f32;
use crate::pil::{self, Filter, Plane};
use crate::pyjson::round_int;
use image::RgbImage;
use std::path::{Path, PathBuf};

pub type Point = (i64, i64);
pub type BoxHud = (i64, i64, i64, i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Centre,
    Top,
    Bottom,
}

pub const BAR: BoxHud = (-462, -140, 462, -28); // BOTTOM: the station's button bar
pub const BAR_RED: f64 = 0.5;
pub const UNDOCK: Point = (0, 91); // TOP
pub const DOCK: Point = (0, 105); // TOP: the in-flight DOCK button
pub const DOCK_BOX: BoxHud = (-40, 60, 40, 160); // TOP: the DOCK button's icon and word
pub const HANGAR: Point = (-630, -89); // BOTTOM
pub const COMMAND: Point = (-240, 465); // CENTRE
pub const OK: Point = (-81, 143); // CENTRE: the confirm dialog's Ok
/// CENTRE: the chosen ship's name atop its description (a hover tooltip covers the one under the picture).
pub const NAME_BOX: BoxHud = (-988, -541, -555, -506);
pub const NAME_MATCH: f64 = 0.92; // live: the same name 1.0; "Advanced Spectre" against the Hel 0.77
/// Below NAME_MATCH (a small HUD) the best slot is taken when it scores this and leads every
/// other slot by NAME_LEAD (live 2026-12-16 at HUD 0.72: own names 0.71-0.81, others 0.64 at most).
pub const NAME_BEST: f64 = 0.7;
pub const NAME_LEAD: f64 = 0.1;

/// The index of the clearly best score: at least NAME_BEST and NAME_LEAD above every other.
pub fn clear_best(scores: &[f64]) -> Option<usize> {
    let (index, best) = scores.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
    let next = scores.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, s)| *s).fold(f64::MIN, f64::max);
    (best >= NAME_BEST && best - next >= NAME_LEAD).then_some(index)
}
/// CENTRE: the two thin red rails of the hangar description's scrollbar, its positive proof (live
/// 2026-11-29: 0.67-0.73 red on every hangar frame, whichever ship is chosen; 0.0 on the Item Shop,
/// an upgrade window and the station lobby).
pub const RAILS: [BoxHud; 2] = [(-476, -486, -472, 440), (-450, -486, -446, 440)];
pub const RAIL_RED: f64 = 0.5;
pub const COMMAND_BOX: BoxHud = (-367, 444, -113, 486); // CENTRE: around the COMMAND button
/// Live: 1.0 where it was learnt (1440), 0.893 on every 4K frame that shows it (2026-12-24: at 0.9 the
/// Hel's COMMAND was missed and the Hel taken for the ship flown); 0.28 at most without it.
pub const COMMAND_MATCH: f64 = 0.6;

/// The hangar's thumbnails, row by row, CENTRE (live: 9 then 6).
pub fn slots() -> Vec<Point> {
    let at = |x: f64, y: i64| (round_int((x * 1.7582 - 1280.0) / 0.865), y);
    [547., 612., 680., 746., 808., 872., 950., 1028., 1112.].iter().map(|&x| at(x, -487))
        .chain([557., 648., 748., 848., 938., 1042.].iter().map(|&x| at(x, -369))).collect()
}

fn data() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets").join("data")
}

/// `<ship>.png`: a name crop at HUD factor 1.
pub fn names() -> PathBuf {
    data().join("ship-names")
}

pub fn command_crop() -> PathBuf {
    data().join("station").join("command.png")
}

/// A learnt crop (`Image.open(path).convert("L")`), or None when there is none.
pub fn learnt(path: &Path) -> Option<Plane> {
    let opened = image::open(path).ok()?;
    Some(match opened {
        image::DynamicImage::ImageLuma8(grey) => Plane::from_gray(&grey),
        other => pil::convert_l(&other.to_rgb8()),
    })
}

/// The Pearson correlation of two equal grey crops as numpy forms it in float32; None when the
/// norm is zero.
pub fn correlation(known: &Plane, seen: &Plane) -> Option<f64> {
    let centred = |plane: &Plane| {
        let values: Vec<f32> = plane.data.iter().map(|&v| v as f32).collect();
        let mean = pairwise_sum_f32(&values) / values.len() as f32;
        values.iter().map(|v| v - mean).collect::<Vec<f32>>()
    };
    let (a, b) = (centred(known), centred(seen));
    let square = |v: &[f32]| pairwise_sum_f32(&v.iter().map(|x| x * x).collect::<Vec<f32>>());
    let norm = (square(&a) * square(&b)).sqrt();
    if norm == 0.0 {
        return None;
    }
    let cross = pairwise_sum_f32(&a.iter().zip(&b).map(|(x, y)| x * y).collect::<Vec<f32>>());
    Some((cross / norm) as f64)
}

/// Whether the chosen hangar ship offers COMMAND (not the ship flown now, which shows DONE).
pub fn command_offered(image: Option<&RgbImage>, scale: Option<f64>) -> bool {
    let (Some(image), Some(known)) = (image, learnt(&command_crop())) else { return false };
    let seen = grey_resized(image, COMMAND_BOX, Anchor::Centre, scale, known.width, known.height);
    correlation(&known, &seen).is_some_and(|score| score >= COMMAND_MATCH)
}

/// The given scale, else the docked bar's own, else the height rule (HUD 1.0). The bar is taken as
/// measured however near the rule it is: live 2026-12-24 at 4K it was 0.9% larger, inside a 2% band
/// that kept the rule, and the hangar's thin rails fell beside their boxes (hangar_not_opened).
pub fn scale_of(image: &RgbImage, scale: Option<f64>) -> f64 {
    let rule = image.height() as f64 / 1665.0;
    scale.filter(|s| *s != 0.0).or_else(|| bar_scale(image)).unwrap_or(rule)
}

/// The docked bar's button pitch in HUD units: separators 285 px apart at 0.8649 (2560 x 1440,
/// HUD 1.0).
const BUTTON_PITCH: f64 = 285.0 / (1440.0 / 1665.0);

/// The least height of a docked bar's button face, as a share of the frame's height.
pub const FACE_HEIGHT: f64 = 0.006;

/// The station scale off the docked button bar: the spacing of the thin separators between its
/// red button faces, on the lowest row that shows two or more of them evenly spaced, over
/// BUTTON_PITCH; None with no bar (in flight, or a window over it). Live 2026-12-16 on 1440 at
/// HUD 0.72 the bar was 0.73 as wide as the height rule put it: the HANGAR click fell beside
/// the button and ship_change ended hangar_not_opened. Separators, not face widths: an open
/// window lights or covers the outer faces.
pub fn bar_scale(image: &RgbImage) -> Option<f64> {
    let (width, height) = (image.width(), image.height());
    let red = |x: u32, y: u32| {
        let p = image.get_pixel(x, y);
        p[0] > 90 && p[0] as f64 > 2.2 * p[1] as f64 && p[0] as f64 > 2.2 * p[2] as f64
    };
    // A face is a twentieth of the frame or more (a ninth at HUD 1.0); in flight smaller red
    // shapes line up near the bottom.
    let shortest = (0.05 * width as f64) as u32;
    let thin = (0.004 * width as f64).max(3.0) as u32;
    for y in (height - height / 8..height).rev() {
        let mut faces: Vec<(u32, u32)> = Vec::new();
        let mut x = 0;
        while x < width {
            if !red(x, y) {
                x += 1;
                continue;
            }
            let left = x;
            while x < width && red(x, y) {
                x += 1;
            }
            if x - left >= shortest {
                faces.push((left, x));
            }
        }
        // Separators of the bar: a thin gap between two faces, each face under a button's width
        // (a seventh of the frame: 0.11 at HUD 1.0).
        let widest = width / 7;
        // Button faces are tall; live 2026-12-25 at 4K in flight the experience bar (a red line
        // a few pixels high along the bottom, in segments) read as a bar at 1.41, and the rest
        // point it placed fell off the frame (ship_change ended before its first step).
        let tall = |(left, right): (u32, u32)| {
            let x = (left + right) / 2;
            let above = (0..=y).rev().take_while(|&row| red(x, row)).count();
            let below = (y + 1..height).take_while(|&row| red(x, row)).count();
            (above + below) as f64 >= (FACE_HEIGHT * height as f64).max(4.0)
        };
        let separators: Vec<f64> = faces.windows(2)
            .filter(|pair| pair[1].0 - pair[0].1 <= thin && pair.iter().all(|&(l, r)| r - l <= widest && tall((l, r))))
            .map(|pair| (pair[0].1 + pair[1].0) as f64 / 2.0).collect();
        if separators.len() < 2 {
            continue;
        }
        let pitches: Vec<f64> = separators.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let (low, high) = pitches.iter().fold((f64::MAX, 0f64), |(l, h), p| (l.min(*p), h.max(*p)));
        // Evenly spaced and one button apart.
        if high > 1.1 * low || low < shortest as f64 || high > widest as f64 * 1.1 {
            continue;
        }
        return Some(pitches.iter().sum::<f64>() / pitches.len() as f64 / BUTTON_PITCH);
    }
    None
}

/// `place` (HUD units from `anchor`) as a pixel.
pub fn point(image: &RgbImage, place: Point, anchor: Anchor, scale: Option<f64>) -> Point {
    let s = scale_of(image, scale);
    let (width, height) = (image.width() as f64, image.height() as f64);
    let base = match anchor {
        Anchor::Centre => (width / 2.0, height / 2.0),
        Anchor::Top => (width / 2.0, 0.0),
        Anchor::Bottom => (width / 2.0, height),
    };
    (round_int(base.0 + place.0 as f64 * s), round_int(base.1 + place.1 as f64 * s))
}

pub fn crop(image: &RgbImage, area: BoxHud, anchor: Anchor, scale: Option<f64>) -> RgbImage {
    let (left, top) = point(image, (area.0, area.1), anchor, scale);
    let (right, bottom) = point(image, (area.2, area.3), anchor, scale);
    pil::crop(image, left, top, right, bottom)
}

/// `rgb.mean(axis=2).astype(np.uint8)`: each pixel's channel mean, truncated.
pub fn channel_mean(rgb: &RgbImage) -> Plane {
    Plane { width: rgb.width() as usize, height: rgb.height() as usize,
            data: rgb.pixels().map(|p| ((p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0) as u8).collect() }
}

/// A box as grey (channel mean), resized (BICUBIC) to `width` x `height`.
pub fn grey_resized(image: &RgbImage, area: BoxHud, anchor: Anchor, scale: Option<f64>, width: usize, height: usize) -> Plane {
    pil::resize(&channel_mean(&crop(image, area, anchor, scale)), width, height, Filter::Bicubic)
}

pub fn red_share(rgb: &RgbImage) -> f64 {
    let total = rgb.width() as usize * rgb.height() as usize;
    if total == 0 {
        return 0.0;
    }
    let red = rgb.pixels().filter(|p| {
        let (r, g, b) = (p[0] as i16, p[1] as i16, p[2] as i16);
        r > 90 && r > g + 45 && r > b + 45
    }).count();
    red as f64 / total as f64
}

/// Whether the station's button bar shows (and not the all-red galaxy map, nor the flight HUD).
///
/// Live 2026-12-24 in Spectris: the red nebula behind the radar filled 0.68 of the bar's box, and
/// a travel that had arrived ended as docked. Docked there is no hull card, so a frame whose HUD
/// scale measures is in flight.
pub fn docked(image: Option<&RgbImage>, scale: Option<f64>) -> bool {
    image.is_some_and(|image| !map_shown(Some(image)) && red_share(&crop(image, BAR, Anchor::Bottom, scale)) >= BAR_RED
        && detect_scale(image).0.is_none())
}

/// Whether the in-flight DOCK button shows at the top centre: its white icon and word (live:
/// 0.148 of the box white; 0.0 on every flight and map frame without it). White, not only
/// bright: live 2026-12-02 Hatir's yellow nebula behind the box read 0.07-0.09 over 170 grey,
/// so a dock was clicked with no button there and the dock failed.
pub fn dock_offered(image: Option<&RgbImage>, scale: Option<f64>) -> bool {
    let Some(image) = image else { return false };
    if docked(Some(image), scale) || map_shown(Some(image)) {
        return false;
    }
    let area = crop(image, DOCK_BOX, Anchor::Top, scale);
    let total = area.width() as usize * area.height() as usize;
    let white = area.pixels().filter(|p| {
        let (high, low) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
        (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0 > 170.0 && high - low < 40
    }).count();
    total > 0 && white as f64 / total as f64 >= 0.04
}

/// The own hull card's right and bottom ends from the frame's top left corner, in HUD units.
pub const HULL_CARD: Point = (310, 170);

/// The least share of red that green and blue have in a red name's letters.
pub const LETTER_PALENESS: f64 = 0.25;

/// Long red name labels ("UPGRADED CYLON OUTPOST") in flight, widest first, as click points.
///
/// Live after a beacon jump the outpost sat ~450 m off, unselected, and DOCK showed only once it
/// was: a click on its name selected it; a click on its distance label did not. Red letters joined
/// sideways (a word gap) make one label; the quest list, the top bar, the chat tabs and the own
/// hull card are left out (live 2026-12-24 in Tartalon at 4K the red hull bar was the one "name"
/// found, and select_outpost clicked it).
///
/// Letters are told from a red sky by their paleness: live 2026-12-27 in Spectris at 4K a red nebula
/// matched the marker red, joined the letters into one patch, and FORTIFIED CYLON OUTPOST 444 m off
/// gave no name (dock_not_offered, inc-19becc69). Green and blue are 0.37 of red in the letters and
/// 0.05-0.15 in that nebula; the planet's orange has no blue.
pub fn friendly_names(image: &RgbImage, scale: f64) -> Vec<Point> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (right, top, bottom) = ((0.78 * width as f64) as usize, (0.06 * height as f64) as usize, (0.92 * height as f64) as usize);
    let card = ((HULL_CARD.0 as f64 * scale) as usize, (HULL_CARD.1 as f64 * scale) as usize);
    let mut mask = vec![false; width * height];
    for (x, y, pixel) in image.enumerate_pixels() {
        let (x, y) = (x as usize, y as usize);
        mask[y * width + x] = x < right && y >= top && y < bottom && !(x < card.0 && y < card.1)
            && crate::spectris_vision::red(pixel.0)
            && pixel[1].min(pixel[2]) as f64 > LETTER_PALENESS * pixel[0] as f64;
    }
    let joined = crate::cv::dilate(&mask, width, height, 3.max((15.0 * scale) as usize), 1);
    let components = crate::cv::connected_components(&joined, width, height, 4);
    let mut found: Vec<(i64, i64, i64)> = components.stats.iter().skip(1)
        .filter(|s| s.width as f64 >= 150.0 * scale && 8.0 * scale <= s.height as f64 && s.height as f64 <= 22.0 * scale)
        .map(|s| (s.width as i64, (s.left as f64 + s.width as f64 / 2.0) as i64, (s.top as f64 + s.height as f64 / 2.0) as i64))
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.into_iter().map(|(_, x, y)| (x, y)).collect()
}

/// The chosen ship's name, grey, resized to HUD factor 1.
pub fn name_crop(image: &RgbImage, scale: Option<f64>) -> Plane {
    grey_resized(image, NAME_BOX, Anchor::Centre, scale, (NAME_BOX.2 - NAME_BOX.0) as usize, (NAME_BOX.3 - NAME_BOX.1) as usize)
}

/// The share of a grey plane over `level`.
pub fn share_over(plane: &Plane, level: u8) -> f64 {
    if plane.data.is_empty() {
        return f64::NAN;
    }
    plane.data.iter().filter(|&&v| v > level).count() as f64 / plane.data.len() as f64
}

/// Whether the hangar panel shows: a ship's name atop its description (live: 0.019-0.095 of
/// the box over 180 grey open, 0.0 closed). The Hangar button toggles it: click only when shut.
/// The Item Shop also lights that box (live 2026-11-29: the ship change took it for the hangar and
/// clicked the thumbnails' places on it, one an UPGRADE button), so it must be shut, and the
/// hangar's own scrollbar rails must show.
pub fn hangar_open(image: Option<&RgbImage>, scale: Option<f64>) -> bool {
    let Some(image) = image else { return false };
    if crate::gear::shop_open(Some(image), scale, &crate::gear::crops()) || share_over(&name_crop(image, scale), 180) < 0.01 {
        return false;
    }
    RAILS.iter().all(|rail| rail_share(&crop(image, *rail, Anchor::Centre, scale)) >= RAIL_RED)
}

/// The red share of a rail box's reddest pixel column: the rail is one line, and at a small HUD
/// its box is three pixels wide around it (live 2026-12-16 at HUD 0.72: the box's share was
/// 0.33 with the rail drawn whole, and the open hangar read shut).
pub fn rail_share(rgb: &RgbImage) -> f64 {
    (0..rgb.width()).map(|x| red_share(&image::imageops::crop_imm(rgb, x, 0, 1, rgb.height()).to_image()))
        .fold(0.0, f64::max)
}

/// How well the chosen ship's name matches `ship`'s learnt crop (-1..1); None unlearnt.
pub fn name_score(image: &RgbImage, ship: &str, scale: Option<f64>, names: &Path) -> Option<f64> {
    let known = learnt(&names.join(format!("{}.png", ship.to_lowercase())))?;
    if (known.width, known.height) != ((NAME_BOX.2 - NAME_BOX.0) as usize, (NAME_BOX.3 - NAME_BOX.1) as usize) {
        return None;
    }
    // The best fit a few pixels around the box: at a small HUD the name is a dozen pixels high
    // and one pixel off the measured scale halves the correlation (live 2026-12-16 at HUD 0.72:
    // "Advanced Hel" scored 0.43 against its own learnt crop and the ship change missed it).
    let (left, top) = point(image, (NAME_BOX.0, NAME_BOX.1), Anchor::Centre, scale);
    let (right, bottom) = point(image, (NAME_BOX.2, NAME_BOX.3), Anchor::Centre, scale);
    let mut best = f64::MIN;
    for dx in -3..=3 {
        for dy in -2..=2 {
            for grow in (-12..=12).step_by(2) {
                // The learnt crop brought down to the frame's size: shrinking keeps the letters the
                // game draws there, enlarging the frame's would blur them.
                let (w, h) = ((right - left + grow).max(1), (bottom - top + grow * (bottom - top) / (right - left).max(1)).max(1));
                let seen = channel_mean(&pil::crop(image, left + dx, top + dy, left + dx + w, top + dy + h));
                let small = pil::resize(&known, seen.width, seen.height, Filter::Bicubic);
                best = best.max(correlation(&small, &seen).unwrap_or(0.0));
            }
        }
    }
    Some(best)
}

pub fn learn_name(image: &RgbImage, ship: &str, scale: Option<f64>, names: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(names)?;
    name_crop(image, scale).to_gray().save(names.join(format!("{}.png", ship.to_lowercase()))).map_err(std::io::Error::other)
}
