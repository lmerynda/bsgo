// Scratch probe: reads every weapon slot's ammo plate off a 4K frame and prints the white mask.
use bsgo::ammo_plates::{read_ammo, BOX, WHITE, crop_rgb};
use bsgo::weapon_slots::plate;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = image::open(&args[1]).unwrap().to_rgb8();
    let scale: f64 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(1.5124);
    for slot in 1..=8u8 {
        println!("slot {slot}: {:?}", read_ammo(&image, scale, slot));
    }
    if let Some(path) = args.get(4) { let rows: Vec<String> = std::fs::read_to_string(path).unwrap().lines().filter(|l| !l.is_empty()).map(String::from).collect(); score_mask(&rows); return; }
    let slot: u8 = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(3);
    let (w, h) = (image.width() as f64, image.height() as f64);
    let (dx, dy) = plate(slot);
    let (cx, cy) = (w - dx * scale, h - dy * scale);
    let b: Vec<i64> = [cx, cy, cx, cy].iter().zip(BOX).map(|(c, d)| (c + d * scale).round() as i64).collect();
    let px = crop_rgb(&image, b[0], b[1], b[2], b[3]);
    let width = (b[2] - b[0]) as usize;
    for row in px.chunks(width) {
        println!("{}", row.iter().map(|p| if p[0].min(p[1]).min(p[2]) > WHITE { '#' } else { '.' }).collect::<String>());
    }
}

// Scores each glyph of a printed mask (rows of '#'/'.') against the bank, like read_ammo.
#[allow(dead_code)]
pub fn score_mask(rows: &[String]) {
    use bsgo::pil::{self, Filter, Plane};
    let bank: serde_json::Value = serde_json::from_str(include_str!("../assets/ammo-plate-digits.json")).unwrap();
    let grid = |w: usize, h: usize, d: &[bool]| -> Vec<f64> {
        pil::resize(&Plane::from_mask(w, h, d), 6, 9, Filter::Bilinear).data.iter().map(|&v| v as f64 / 255.0).collect() };
    let h = rows.len(); let w = rows[0].len();
    let at = |x: usize, y: usize| rows[y].as_bytes()[x] == b'#';
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| at(x, y))).collect();
    let mut x = 0;
    while x < w {
        if !cols[x] { x += 1; continue; }
        let s = x; while x < w && cols[x] { x += 1; }
        let ys: Vec<usize> = (0..h).filter(|&y| (s..x).any(|xx| at(xx, y))).collect();
        let (t, b) = (ys[0], ys[ys.len() - 1] + 1);
        let data: Vec<bool> = (t..b).flat_map(|y| (s..x).map(move |xx| (y, xx))).map(|(y, xx)| at(xx, y)).collect();
        let g = grid(x - s, b - t, &data);
        let mut sc: Vec<(f64, String)> = bank["digits"].as_object().unwrap().iter().filter(|(k, _)| *k != "1").map(|(k, v)| {
            let r: Vec<&str> = v[0].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
            let rd: Vec<bool> = r.iter().flat_map(|l| l.chars().map(|c| c == '1')).collect();
            let rg = grid(r[0].len(), r.len(), &rd);
            (g.iter().zip(&rg).map(|(a, b)| (a - b).abs()).sum::<f64>() / g.len() as f64, k.clone())
        }).collect();
        sc.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        println!("glyph cols {s}-{x} aspect {:.2}: {:?}", (x - s) as f64 / (b - t) as f64, &sc[..3]);
    }
}
