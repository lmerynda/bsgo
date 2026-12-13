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
