//! Blue (Colonial) ships by the name over them: a bot or somebody else.
//!
//! The user, 2026-12-28: "NPC have only ship name. So there is only as many of them", and of the
//! bots seen so far: "they dont aggro until we come close 2k line 1,5k escort, 1k strike". A
//! player's label adds lines (the ship, a title, a squadron). The list and where each entry comes
//! from: docs/design/colonial-ships.md.

use crate::exception::Exception;
use crate::spectris_vision::{Colour, Marker};
use image::{GrayImage, Luma, RgbImage, imageops};
use std::path::Path;

/// The game writes a name over a ship only this near, in metres: farthest name read on saved
/// pictures 2159 m, nearest ship without one 2203 m.
pub const NAME_RANGE: i64 = 2150;

const LINE: i64 = 2000;
const ESCORT: i64 = 1500;
const STRIKE: i64 = 1000;

/// A bot's ship and the distance in metres within which it attacks.
const SHIPS: [(&str, i64); 15] = [
    ("VIPER", STRIKE), ("VIPER MK II", STRIKE), ("VIPER MK VII", STRIKE), ("RAPTOR", STRIKE), ("RHINO", STRIKE),
    ("SCYTHE", ESCORT), ("MAUL", ESCORT), ("GLAIVE", ESCORT), ("HALBERD", ESCORT), ("COLONIAL MINING SHIP", ESCORT),
    ("AESIR", LINE), ("VANIR", LINE), ("JOTUNN", LINE), ("GUNGNIR", LINE), ("REVENANT", LINE),
];
/// The ranks bots carry. Not "Advanced": that is a player's upgraded ship, the second line of a
/// player's label.
const RANKS: [&str; 4] = ["", "ELITE", "EXPERT", "SEASONED"];

/// The label over a blue ship.
#[derive(Clone, Debug, PartialEq)]
pub struct ShipName {
    /// The listed name for a bot, else the label's lines as read, joined with " / ".
    pub label: String,
    /// For a bot, how near it attacks; None for a player or a name not on the list.
    pub attacks_within: Option<i64>,
}

/// One line of text and its box in the picture it was read on.
#[derive(Clone, Debug)]
struct Line {
    text: String,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Line {
    fn centre(&self) -> f64 {
        (self.left + self.right) / 2.0
    }
}

/// A name's letters and digits.
fn plain(text: &str) -> Vec<char> {
    text.to_uppercase().chars().filter(char::is_ascii_alphanumeric).collect()
}

fn edits(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

/// The bot a one-line label names, allowing one misread letter in five ("EXPERT JOTI-INN").
fn bot(line: &str) -> Option<ShipName> {
    let read = plain(line);
    RANKS.iter().flat_map(|rank| SHIPS.iter().map(move |(ship, near)| (format!("{rank} {ship}").trim().to_string(), *near)))
        .map(|(name, near)| (edits(&read, &plain(&name)), name, near))
        .filter(|(wrong, name, _)| *wrong <= plain(name).len() / 5)
        .min_by_key(|(wrong, ..)| *wrong)
        .map(|(_, label, near)| ShipName { label, attacks_within: Some(near) })
}

/// The name over the blue ship whose distance label is `marker`; None when no text is read there.
/// `scale` is the HUD's (the image's height / 1665 at the usual 150% UI).
pub fn read(image: &RgbImage, scale: f64, marker: &Marker) -> Option<ShipName> {
    // Measured on 4K pictures (scale 1.2973): the label ends about 110-210 px above the number.
    let unit = scale / 1.2973;
    let (width, above, below) = (760.0 * unit, 360.0 * unit, 30.0 * unit);
    let left = (marker.x as f64 + 50.0 * unit - width / 2.0).max(0.0);
    let top = (marker.y as f64 - above).max(0.0);
    let right = (left + width).min(image.width() as f64);
    let bottom = (marker.y as f64 + below).min(image.height() as f64);
    if right - left < 1.0 || bottom - top < 1.0 {
        return None;
    }
    let crop = imageops::crop_imm(image, left as u32, top as u32, (right - left) as u32, (bottom - top) as u32).to_image();
    let zoom = 2.0 / unit;
    let crop = imageops::resize(&crop, (crop.width() as f64 * zoom) as u32, (crop.height() as f64 * zoom) as u32,
                                imageops::FilterType::CatmullRom);
    // Black text on white, by how much bluer than red a pixel is.
    let page = GrayImage::from_fn(crop.width(), crop.height(), |x, y| {
        let p = crop.get_pixel(x, y).0;
        Luma([255 - (p[2] as i32 - p[0] as i32).saturating_mul(3).clamp(0, 255) as u8])
    });
    let lines = recognize(&page).ok()?;
    label(&lines, ((marker.x as f64 - left) * zoom, (marker.y as f64 - top) * zoom))
}

/// The label's lines over the number at `number`: the lowest line of words there and those
/// stacked on it.
fn label(lines: &[Line], number: (f64, f64)) -> Option<ShipName> {
    let mut words: Vec<&Line> = lines.iter()
        .filter(|l| plain(&l.text).iter().filter(|c| c.is_alphabetic()).count() >= 3)
        .filter(|l| edits(&plain(&l.text), &plain("MISSILE")) > 2)
        .filter(|l| l.bottom < number.1 - 60.0)
        .collect();
    words.sort_by(|a, b| b.bottom.total_cmp(&a.bottom));
    let mut stack: Vec<&Line> = Vec::new();
    for line in words {
        let fits = match stack.last() {
            None => (line.centre() - number.0 - 100.0).abs() < 180.0,
            Some(under) => (line.centre() - under.centre()).abs() < 90.0
                && under.top - line.bottom < 1.2 * (under.bottom - under.top),
        };
        if fits {
            stack.push(line);
        }
    }
    let stack: Vec<&str> = stack.iter().rev().map(|l| l.text.as_str()).collect();
    match stack[..] {
        [] => None,
        [only] => Some(bot(only).unwrap_or_else(|| ShipName { label: only.to_string(), attacks_within: None })),
        _ => Some(ShipName { label: stack.join(" / "), attacks_within: None }),
    }
}

/// Windows' own text reader (Windows.Media.Ocr) on a grey picture.
#[cfg(windows)]
fn recognize(page: &GrayImage) -> windows::core::Result<Vec<Line>> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    use windows::core::HSTRING;

    let buffer = CryptographicBuffer::CreateFromByteArray(page.as_raw())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Gray8, page.width() as i32, page.height() as i32)?;
    let engine = OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from("en-US"))?)?;
    let mut lines = Vec::new();
    for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
        let mut row = Line { text: line.Text()?.to_string(), left: f64::MAX, top: f64::MAX, right: 0.0, bottom: 0.0 };
        for word in line.Words()? {
            let b = word.BoundingRect()?;
            row.left = row.left.min(b.X as f64);
            row.top = row.top.min(b.Y as f64);
            row.right = row.right.max((b.X + b.Width) as f64);
            row.bottom = row.bottom.max((b.Y + b.Height) as f64);
        }
        lines.push(row);
    }
    Ok(lines)
}

#[cfg(not(windows))]
fn recognize(_page: &GrayImage) -> Result<Vec<Line>, ()> {
    Err(())
}

/// `ship-names <picture>...`: the blue ships on saved pictures and the names read over them.
pub fn main(argv: &[String]) -> Result<String, Exception> {
    let mut rows = Vec::new();
    for path in argv {
        let image = image::open(Path::new(path)).map_err(|e| Exception::new("ValueError", &format!("{path}: {e}")))?.to_rgb8();
        let scale = crate::hud_scale::detect_scale(&image).0.unwrap_or(image.height() as f64 / 1665.0);
        rows.push(path.clone());
        for marker in crate::spectris_vision::colour_markers(&image, scale, Colour::Blue, None) {
            let started = std::time::Instant::now();
            let name = if marker.distance > NAME_RANGE { "too far for a name".to_string() } else {
                match read(&image, scale, &marker) {
                    None => "no name read".to_string(),
                    Some(ShipName { label, attacks_within: Some(near) }) => format!("{label} (bot, attacks within {near} m)"),
                    Some(ShipName { label, .. }) => format!("{label} (not on the bot list)"),
                }
            };
            rows.push(format!("  {} m: {name} [{} ms]", marker.distance, started.elapsed().as_millis()));
        }
    }
    Ok(rows.join("\n"))
}
