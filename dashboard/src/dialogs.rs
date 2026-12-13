//! Game dialogs that answer with a click: a run must never click while one is up (`dialogs.py`).
//!
//! Live in Hatir (2026-11-17, at the Cylon beacon): "SQUADRON INVITATION - You have been invited
//! to a squadron by ___, do you accept?" with No / Yes buttons came up in the middle of the
//! screen while Auto-mine's scan pass was clicking rocks; a click on Yes joins another player's
//! squadron. The dialog is a flat dark panel ((15, 15, 15), no spread at all) centred on the
//! screen, its buttons a dark red ((116, 37, 37)) row under it. Flight views there spread 27-37.
//! Places are HUD units from the screen's centre (pixels / HUD factor; measured at 0.8678).
//!
//! The game's exit prompt, "ARE YOU SURE YOU WANT TO EXIT THE GAME? YES / NO", is a smaller box
//! near the top: its inside a flat dark red ((13, 1, 1)) above the text and under the buttons.
//! Live it came up twice in a night (Escape from a phone over RustDesk, it seems) and the game
//! closed: a click on YES quits.

use crate::np;
use crate::pil;
use crate::pyjson::round_int;
use image::RgbImage;

pub type HudBox = (i64, i64, i64, i64);

pub const BODY: HudBox = (-346, 0, 346, 75); // the message area
pub const BUTTONS: [HudBox; 2] = [(-12, 109, 127, 144), (196, 109, 334, 144)]; // No, Yes
pub const FLAT: f64 = 4.; // the body's spread: 0 live on the dialog
pub const DARK: f64 = 40.; // its mean brightness: 15 live
pub const RED: f64 = 0.5; // share of a button box in its red
pub const EXIT_BANDS: [HudBox; 2] = [(-184, -574, 184, -565), (-184, -463, 184, -454)]; // flat dark red inside the exit prompt

/// The pixels of `hud_box` (HUD units from the centre) as numpy slices them: (x0, y0, x1, y1), possibly empty.
fn region(rgb: &RgbImage, scale: f64, hud_box: HudBox) -> (usize, usize, usize, usize) {
    let (width, height) = (rgb.width() as f64, rgb.height() as f64);
    let at = |size: f64, value: i64| round_int(size / 2.0 + value as f64 * scale).max(0) as usize;
    let (left, top, right, bottom) = (at(width, hud_box.0), at(height, hud_box.1), at(width, hud_box.2), at(height, hud_box.3));
    let (right, bottom) = (right.min(rgb.width() as usize), bottom.min(rgb.height() as usize));
    (left.min(right), top.min(bottom), right, bottom)
}

/// The channel values in the region, row-major ([r, g, b] per pixel when `channel` is None).
fn values(rgb: &RgbImage, (x0, y0, x1, y1): (usize, usize, usize, usize), channel: Option<usize>) -> Vec<f64> {
    let mut out = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let p = rgb.get_pixel(x as u32, y as u32).0;
            match channel {
                Some(c) => out.push(p[c] as f64),
                None => out.extend(p.iter().map(|&v| v as f64)),
            }
        }
    }
    out
}

/// The exit prompt's flat dark red: red 8-25, next to no green or blue (1 live; flight 6+).
pub fn exit_prompt(rgb: &RgbImage, scale: f64) -> bool {
    for band in EXIT_BANDS {
        let area = region(rgb, scale, band);
        if area.0 == area.2 || area.1 == area.3 {
            return false;
        }
        let r = values(rgb, area, Some(0));
        let red = np::mean(&r);
        if !((8.0..=25.0).contains(&red) && np::mean(&values(rgb, area, Some(1))) < 3.0
             && np::mean(&values(rgb, area, Some(2))) < 3.0 && np::std(&r) < 4.0) {
            return false;
        }
    }
    true
}

/// Whether a two-button game dialog (an invitation, the exit prompt) is up.
pub fn dialog_shown(image: Option<&RgbImage>, scale: Option<f64>) -> bool {
    let Some(rgb) = image else { return false };
    let scale = scale.filter(|&s| s != 0.0).unwrap_or(rgb.height() as f64 / 1665.0);
    if exit_prompt(rgb, scale) {
        return true;
    }
    let body = region(rgb, scale, BODY);
    if body.0 == body.2 || body.1 == body.3 {
        return false;
    }
    let all = values(rgb, body, None);
    if np::std(&all) > FLAT || np::mean(&all) > DARK {
        return false;
    }
    let red = |hud_box: HudBox| {
        let (x0, y0, x1, y1) = region(rgb, scale, hud_box);
        if x0 == x1 || y0 == y1 {
            return 0.0;
        }
        let mut count = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let [r, g, b] = rgb.get_pixel(x as u32, y as u32).0.map(i16::from);
                count += (r > 90 && r > g + 50 && r > b + 50) as usize;
            }
        }
        count as f64 / ((x1 - x0) * (y1 - y0)) as f64
    };
    BUTTONS.iter().any(|&b| red(b) >= RED)
}

/// The game's "CONNECTION LOST" screen (live 2026-11-24 03:00: a server restart or kick):
/// a black screen with only a block of white text and a Close button around its centre, and
/// no HUD. Live nearly all of it is under 40 and every bright pixel sits in the middle.
pub fn connection_lost(image: Option<&RgbImage>) -> bool {
    let Some(image) = image else { return false };
    let grey = pil::convert_l(image);
    let (height, width) = (grey.height, grey.width);
    if height == 0 || width == 0 || (grey.data.iter().filter(|&&v| v < 40).count() as f64 / grey.data.len() as f64) < 0.97 {
        return false;
    }
    let (top, bottom, left, right) = (height * 3 / 10, height * 7 / 10, width * 3 / 10, width * 7 / 10);
    let mut inside = 0;
    let mut total = 0;
    for y in 0..height {
        for x in 0..width {
            if grey.data[y * width + x] > 150 {
                total += 1;
                inside += (top <= y && y < bottom && left <= x && x < right) as usize;
            }
        }
    }
    let area = (height * width) as f64;
    inside as f64 >= 0.0005 * area && (total - inside) as f64 <= 0.0001 * area
}
