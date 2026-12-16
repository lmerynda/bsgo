//! The galaxy map's sector table and the text rules over it (`galaxy_map.py`, its
//! image-free part).
//!
//! Ported in the infra wave because `stats` files runs under `known_sector`; the map
//! readers (`card_shown`, `jump_rows`, `beacon_point`, `colonial`, `sector_point`,
//! `map_shown`, ...) belong to the vision wave and are appended here by it.
//! `SECTORS` is a slice in the dict's insertion order.

use crate::difflib;

/// Every named sector off the 2026-11-24 map, at its point in map-height units.
pub const SECTORS: &[(&str, (f64, f64))] = &[
    ("101 CRUCIS", (1.3207, 0.7561)),
    ("103 HELEB", (1.1436, 0.8871)),
    ("169 ARETIS", (0.9792, 0.3975)),
    ("21 TICHE", (1.1653, 0.5583)),
    ("227 GEMINO", (1.0126, 0.2674)),
    ("242 APOLLID", (1.2475, 0.8844)),
    ("276 EXRUN", (1.1247, 0.3875)),
    ("32 SERPENTOS", (1.0009, 0.5122)),
    ("47 TARTALON", (1.2900, 0.5456)),
    ("51 BONAMIST", (0.9404, 0.5917)),
    ("68 LEPPORIS", (1.0470, 0.6432)),
    ("69 OTAAN", (1.0090, 0.8681)),
    ("74 IMSIDA", (1.0831, 0.7859)),
    ("82 TENLAND", (0.8799, 0.4625)),
    ("84 CERBERO", (0.9413, 0.7425)),
    ("ABALON", (0.4941, 0.4237)),
    ("ALPHA CETI", (0.2132, 0.9250)),
    ("ANACHRON", (1.1599, 0.6775)),
    ("BETA ANTINI", (0.3532, 0.8970)),
    ("BETA PLEIADIS", (0.3107, 0.3550)),
    ("CALIBAAN", (0.7272, 0.2584)),
    ("CANARIS", (1.3261, 0.8437)),
    ("DELTA AURICAN", (0.5167, 0.2963)),
    ("DELTA CANOPIS", (0.1084, 0.5429)),
    ("EPSILON IORDIANI", (0.2195, 0.5845)),
    ("EPSILON KRAU", (0.2656, 0.8022)),
    ("FENRIS", (1.2078, 0.7940)),
    ("GAMMA GURUN", (0.3821, 0.4444)),
    ("HATIR", (0.6025, 0.1987)),
    ("HUGINN", (0.6025, 0.6323)),
    ("KRYPHON", (0.3921, 0.5411)),
    ("MARSAMXETT", (0.3460, 0.6504)),
    ("MUNINN", (0.8266, 0.3577)),
    ("MUSPELL", (0.3930, 0.2457)),
    ("NASTROND", (0.8401, 0.6269)),
    ("NILFHEL", (1.1337, 0.2602)),
    ("OMICRON DECIMUS", (0.5818, 0.7913)),
    ("OMICRON PERCEI", (0.0831, 0.6893)),
    ("RAASTABAN", (0.7290, 0.7579)),
    ("RAYET", (0.1256, 0.8916)),
    ("SPECTRIS", (1.2936, 0.6621)),
    ("TANNHAUSER", (0.7317, 0.8537)),
    ("TAU ALTAAR", (0.5050, 0.7091)),
    ("TAU CARINAI", (0.2186, 0.6938)),
    ("TAU NEHMET", (0.1256, 0.8031)),
    ("VIDOFNIR", (0.8663, 0.2222)),
    ("WEGELIN", (0.3930, 0.7841)),
];

/// Map distance to light years.
pub const LY_PER_UNIT: f64 = 30.2;

fn point(name: &str) -> Option<(f64, f64)> {
    SECTORS.iter().find(|(n, _)| *n == name).map(|(_, p)| *p)
}

fn is_sector(name: &str) -> bool {
    point(name).is_some()
}

/// Python's `str.strip().upper()`.
fn normal(text: Option<&str>) -> String {
    text.unwrap_or("").trim().to_uppercase()
}

/// The SECTORS name for `text`: exact, or the one sector whose name contains it.
pub fn sector_named(text: Option<&str>) -> Option<&'static str> {
    let text = normal(text);
    if let Some((name, _)) = SECTORS.iter().find(|(n, _)| *n == text) {
        return Some(name);
    }
    let found: Vec<&'static str> = SECTORS.iter().map(|(n, _)| *n).filter(|n| !text.is_empty() && n.contains(&text)).collect();
    if found.len() == 1 { Some(found[0]) } else { None }
}

/// Light years between two named sectors (panics on an unknown name, as Python's KeyError).
pub fn distance_ly(a: &str, b: &str) -> f64 {
    let (ax, ay) = point(a).unwrap_or_else(|| panic!("unknown sector {a}"));
    let (bx, by) = point(b).unwrap_or_else(|| panic!("unknown sector {b}"));
    LY_PER_UNIT * ((ax - bx).powi(2) + (ay - by).powi(2)).powf(0.5)
}

/// The galaxy map's name for a sector the top bar read, misread or not ("H?IR" -> "HATIR");
/// None when too little was read to tell or when two sectors are as close.
pub fn known_sector(text: Option<&str>) -> Option<&'static str> {
    let text = normal(text);
    if let Some((name, _)) = SECTORS.iter().find(|(n, _)| *n == text) {
        return Some(name);
    }
    let letters = text.replace('?', "");
    let mut scores: Vec<(f64, &'static str)> = SECTORS.iter().map(|(n, _)| (difflib::ratio(&letters, n), *n)).collect();
    // sorted(..., reverse=True): ratio, then name, both descending.
    scores.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap().then(y.1.cmp(x.1)));
    if !letters.is_empty() && scores[0].0 >= 0.6 && scores[0].0 - scores[1].0 >= 0.1 {
        return Some(scores[0].1);
    }
    None
}

/// `re.fullmatch` of `read` where "?" is `.{1,2}` and every other character is literal.
fn wildcard_match(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('?', rest)) => (1..=2).any(|n| name.len() >= n && name[..n].iter().all(|c| *c != '\n')
            && wildcard_match(rest, &name[n..])),
        Some((c, rest)) => name.first() == Some(c) && wildcard_match(rest, &name[1..]),
    }
}

/// Whether a top-bar read is sector `name`: "?" stands for one letter not learnt yet, or two.
pub fn same_sector(read: Option<&str>, name: Option<&str>) -> bool {
    let (read, name) = (normal(read), normal(name));
    let pattern: Vec<char> = read.chars().collect();
    let name: Vec<char> = name.chars().collect();
    !read.is_empty() && wildcard_match(&pattern, &name)
}

/// Whether a top-bar read is nearer sector `name` than `other`.
pub fn reads_as(read: Option<&str>, name: Option<&str>, other: Option<&str>) -> bool {
    let read_text = normal(read);
    if read_text.is_empty() {
        return false;
    }
    let near = |target: Option<&str>| difflib::ratio(&read_text, &normal(target));
    same_sector(Some(&read_text), name) || near(name) > near(other)
}

/// Sectors to try as the next hop toward `target`, nearest the target first.
pub fn hops_toward(here: &str, target: &str) -> Vec<&'static str> {
    let goal = if is_sector(here) { distance_ly(here, target) } else { f64::INFINITY };
    let mut hops: Vec<&'static str> = SECTORS.iter().map(|(n, _)| *n)
        .filter(|n| *n != here && *n != target && distance_ly(n, target) < goal).collect();
    hops.sort_by(|a, b| distance_ly(a, target).partial_cmp(&distance_ly(b, target)).unwrap());
    hops
}

// ---- image reading (vision wave) ----

/// Share of the middle half red when the map is open.
pub const MAP_RED: f64 = 0.4;
/// Where the card's left border can be, from the sector's point, in HUD units: x from, x to, y from, y to.
pub const CARD_EDGE: (f64, f64, f64, f64) = (20., 50., 25., 125.);
pub const CARD_BORDER: f64 = 220.; // the border line's grey: 238-248 live, over the map's red, the nebula or black
pub const CARD_STEP: f64 = 40.; // the card's body is this much lighter than what is left of it: 50-88 live
/// Where the card's jump rows can be, from the click, in HUD units.
pub const ROW_BAND: (f64, f64, f64, f64) = (60., 60., 330., 300.);
pub const ROW_CONTRAST: f64 = 25.; // a row button is this much darker than the card within ~20 px around it
pub const CARD_LIGHT: f64 = 120.; // ... and that card is at least this light (not the map's red under it)

/// `image.convert("L").crop(box)` as (width, height, row-major values).
fn grey_crop(image: &image::RgbImage, x0: i64, y0: i64, x1: i64, y1: i64) -> crate::pil::Plane {
    crate::pil::convert_l(&crate::pil::crop(image, x0, y0, x1, y1))
}

/// Whether the sector card shows beside `point` (the click that opened it): its left border, a
/// bright 1-px line ~34 HUD units right of the click, with the card's translucent body lighter
/// than what is beside it. Live 2026-11-30 the cards of Spectris and 101 Crucis hung past the
/// map panel over black: their body read green 136-139, under the old light-body test's 150, so
/// travel took them for no card and dropped their jump rows (Tartalon "out of range" at 3.8 LY).
pub fn card_shown(image: Option<&image::RgbImage>, point: Option<(f64, f64)>, scale: f64) -> bool {
    let (Some(image), Some(point)) = (image, point) else { return false };
    if scale == 0.0 {
        return false;
    }
    let at = |base: f64, value: f64| crate::pyjson::round_int(base + value * scale);
    let (x0, x1, y0, y1) = (at(point.0, CARD_EDGE.0), at(point.0, CARD_EDGE.1), at(point.1, CARD_EDGE.2), at(point.1, CARD_EDGE.3));
    let grey = grey_crop(image, x0 - 4, y0, x1 + 4, y1);
    if grey.height < 10 || grey.width < 9 {
        return false;
    }
    let column: Vec<f64> = (0..grey.width)
        .map(|x| crate::cv::median(&(0..grey.height).map(|y| grey.data[y * grey.width + x] as f64).collect::<Vec<_>>()))
        .collect();
    (4..column.len() - 4).any(|x| column[x] >= CARD_BORDER && column[x + 3] >= column[x - 3] + CARD_STEP)
}

/// The card's jump-row buttons, top down ([Sector, Beacon] for another sector in range,
/// [Beacon] for the own sector, [] out of range): bands darker than the card right above and
/// below them, found, not placed. Live, Bonamist's card (an outpost sector, with progress and
/// carrier lines) put its Beacon row 21 px lower than Hatir's, and Otaan's, low on the panel over
/// its dark frame, read body 141 / buttons 98 where Bonamist's read 187 / 130.
pub fn jump_rows(image: Option<&image::RgbImage>, point: Option<(f64, f64)>, scale: f64) -> Vec<(i64, i64)> {
    let (Some(image), Some(point)) = (image, point) else { return Vec::new() };
    if scale == 0.0 {
        return Vec::new();
    }
    let at = |base: f64, value: f64| crate::pyjson::round_int(base + value * scale);
    let (left, top, right, bottom) = (at(point.0, ROW_BAND.0), at(point.1, ROW_BAND.1), at(point.0, ROW_BAND.2), at(point.1, ROW_BAND.3));
    let grey = grey_crop(image, left, top, right, bottom);
    if grey.data.is_empty() {
        return Vec::new();
    }
    let median: Vec<f64> = grey.data.chunks(grey.width)
        .map(|row| crate::cv::median(&row.iter().map(|&v| v as f64).collect::<Vec<_>>())).collect();
    let reach = 4.max(crate::pyjson::round_int(20.0 * scale)) as usize;
    let maximum = |part: &[f64]| part.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let rows: Vec<bool> = (0..median.len()).map(|row| {
        let above = &median[row.saturating_sub(reach)..row];
        let below = &median[row + 1..(row + 1 + reach).min(median.len())];
        // Darker than the card on both sides (the map's red under a card is darker still). Live,
        // against the lighter side only, out-of-range cards' text lines read as rows; this way
        // a Sector row is sometimes missed (Otaan's, Aretis's), and a hop then pays the Beacon.
        if above.is_empty() || below.is_empty() {
            return false;
        }
        let card = maximum(above).min(maximum(below));
        card >= CARD_LIGHT && median[row] <= card - ROW_CONTRAST
    }).collect();
    crate::np::runs(&rows).into_iter().filter(|&(start, end)| (end - start) as f64 >= 10.0 * scale)
        .map(|(start, end)| (crate::pyjson::round_int((left + right) as f64 / 2.0),
                             crate::pyjson::round_int(top as f64 + (start + end) as f64 / 2.0)))
        .collect()
}

/// Where the card's Beacon row is (its lowest jump row), or None.
pub fn beacon_point(image: Option<&image::RgbImage>, point: Option<(f64, f64)>, scale: f64) -> Option<(i64, i64)> {
    jump_rows(image, point, scale).last().copied()
}

/// Whether `sector`'s circle shows a Colonial (blue) outpost on the open map: hostile ground to
/// jump into, so such hops are tried last. Live ring colours: Cylon (109, 23, 31), Colonial Huginn
/// (79, 52, 83); half-taken circles and cards over the ring read neither.
pub fn colonial(image: &image::RgbImage, sector: Option<&str>) -> bool {
    let Some((px, py)) = sector_point(Some(image), sector) else { return false };
    if px < 38 || py < 38 || px + 39 > image.width() as i64 || py + 39 > image.height() as i64 {
        return false;
    }
    let mut sums = [0i64; 3];
    let mut count = 0;
    for y in -38i64..39 {
        for x in -38i64..39 {
            let distance = ((x * x + y * y) as f64).sqrt();
            if (22.0..=38.0).contains(&distance) {
                let p = image.get_pixel((px + x) as u32, (py + y) as u32).0;
                for c in 0..3 {
                    sums[c] += p[c] as i64;
                }
                count += 1;
            }
        }
    }
    let [r, _, b] = sums.map(|s| s as f64 / count as f64);
    r < 150.0 && b >= 0.8 * r
}

pub fn red(image: &image::RgbImage) -> crate::np::Mask {
    crate::np::Mask::from_fn(image.width() as usize, image.height() as usize, |x, y| {
        let [r, g, b] = image.get_pixel(x as u32, y as u32).0.map(i16::from);
        r > 150 && r > g + 50 && r > b + 50
    })
}

/// The frame's top and bottom lines: red, but dimmer than `red` at a small HUD.
pub const BORDER_RED: i16 = 130;

fn border_red(image: &image::RgbImage) -> crate::np::Mask {
    crate::np::Mask::from_fn(image.width() as usize, image.height() as usize, |x, y| {
        let [r, g, b] = image.get_pixel(x as u32, y as u32).0.map(i16::from);
        r > BORDER_RED && r > g + 50 && r > b + 50
    })
}

/// The map's red area (left, top, right, bottom): the rows red across the middle columns (the
/// frame's border lines, by `border_red`) and the columns red across the middle rows. None without
/// a map. Live 2026-12-16 at HUD 0.72 on 1440 the bottom line was r 138-144, under `red`'s 150:
/// the bottom fell on the nebula 130 px higher, Hatir's point 80 px left of its circle, no card.
pub fn map_area(image: Option<&image::RgbImage>) -> Option<(i64, i64, i64, i64)> {
    let mask = red(image?);
    let border = border_red(image?);
    let (height, width) = mask.shape();
    let middle_columns = border.slice(0, height, width * 3 / 8, width * 5 / 8);
    let middle_rows = mask.slice(height * 3 / 8, height * 5 / 8, 0, width);
    let rows: Vec<usize> = middle_columns.row_counts().iter().enumerate()
        .filter(|&(_, &n)| n as f64 / middle_columns.width as f64 > 0.5).map(|(i, _)| i).collect();
    let columns: Vec<usize> = middle_rows.column_counts().iter().enumerate()
        .filter(|&(_, &n)| n as f64 / middle_rows.height as f64 > 0.5).map(|(i, _)| i).collect();
    if rows.is_empty() || columns.is_empty() {
        return None;
    }
    Some((columns[0] as i64, rows[0] as i64, columns[columns.len() - 1] as i64, rows[rows.len() - 1] as i64))
}

/// Where `sector`'s circle is on the open map, or None (no map, or a sector not measured yet).
/// `sector` may be a top-bar read with "?" letters: live, Auto-mine read Hatir as "H??R", found no
/// circle for it, skipped its reset jump and ended the run as field_dry. A read with a wrong letter
/// goes to the nearest known sector (known_sector).
pub fn sector_point(image: Option<&image::RgbImage>, sector: Option<&str>) -> Option<(i64, i64)> {
    let name = sector.unwrap_or("").trim().to_uppercase();
    let name = if SECTORS.iter().any(|(known, _)| *known == name) { Some(name) } else {
        let found: Vec<&str> = SECTORS.iter().map(|(known, _)| *known).filter(|known| same_sector(Some(&name), Some(known))).collect();
        // Live 2026-11-29: Gemino read "??7 SEMINO" (G as S), no "?" for it, and the dock failed.
        if found.len() == 1 { Some(found[0].to_string()) } else { known_sector(Some(&name)).map(str::to_string) }
    };
    let place = SECTORS.iter().find(|(known, _)| Some(*known) == name.as_deref())?.1;
    let (left, top, _, bottom) = map_area(image)?;
    let height = (bottom - top) as f64;
    Some((crate::pyjson::round_int(left as f64 + place.0 * height), crate::pyjson::round_int(top as f64 + place.1 * height)))
}

/// The share of the middle half of `image` that is the map's red.
pub fn red_share(image: &image::RgbImage) -> f64 {
    let (width, height) = (image.width() as i64, image.height() as i64);
    red(&crate::pil::crop(image, width / 4, height / 4, 3 * width / 4, 3 * height / 4)).mean()
}

pub fn map_shown(image: Option<&image::RgbImage>) -> bool {
    image.is_some_and(|image| red_share(image) >= MAP_RED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misread_sectors_are_filed_under_the_one_they_are_close_to() {
        // test_stats_bench.BenchTests.test_misread_sectors_are_filed_under_the_one_they_are_close_to
        let read: Vec<_> = ["HATIR", "H?IR", "NUNINN", "?7? EXRUN", "B2 TEN?ANO"].iter().map(|t| known_sector(Some(t))).collect();
        assert_eq!(read, [Some("HATIR"), Some("HATIR"), Some("MUNINN"), Some("276 EXRUN"), Some("82 TENLAND")]);
        for text in [Some("H???? ??"), Some(""), None, Some("????")] {
            assert_eq!(known_sector(text), None, "{text:?}");
        }
    }

    #[test]
    fn wildcards_stand_for_one_or_two_letters() {
        assert!(same_sector(Some("H?IR"), Some("HATIR")));
        assert!(same_sector(Some("h?tir "), Some("HATIR")));
        assert!(!same_sector(Some("H?R"), Some("HATIR")));
        assert!(!same_sector(Some(""), Some("")));
        assert!(reads_as(Some("B2 TEN?ANO"), Some("82 TENLAND"), Some("276 EXRUN")));
        assert_eq!(sector_named(Some("bonamist")), Some("51 BONAMIST"));
        assert_eq!(sector_named(Some("TA")), None);
        let hops = hops_toward("51 BONAMIST", "HATIR");
        assert_eq!(hops[..4], ["DELTA AURICAN", "CALIBAAN", "MUSPELL", "ABALON"]);
        assert!(!hops.contains(&"SPECTRIS"));
    }
}
