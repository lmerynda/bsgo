// Probe: each scan pass's first frame, its rock proposals with colour features, and what clicking
// them did (hit = the scan pass selected it, miss = nothing selected, - = not clicked). One CSV row each.
use image::RgbImage;
use serde_json::Value;

fn hsv(p: &image::Rgb<u8>) -> (f64, f64) {
    let [r, g, b] = p.0.map(f64::from);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    (if mx > 0.0 { (mx - mn) / mx } else { 0.0 }, mx)
}

fn stats(image: &RgbImage, x0: i64, y0: i64, x1: i64, y1: i64, skip: Option<[i64; 4]>) -> (f64, f64, f64, f64, f64) {
    let (w, h) = (image.width() as i64, image.height() as i64);
    let (mut n, mut sat, mut val, mut body, mut dark, mut vivid) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for y in y0.max(0)..y1.min(h) {
        for x in x0.max(0)..x1.min(w) {
            if let Some([a, b, c, d]) = skip && x >= a && x < c && y >= b && y < d { continue; }
            let (s, v) = hsv(image.get_pixel(x as u32, y as u32));
            n += 1.0; sat += s; val += v;
            if v < 35.0 { dark += 1.0 } else if s < 0.35 { body += 1.0 } else if s > 0.45 && v > 60.0 { vivid += 1.0 }
        }
    }
    if n == 0.0 { return (0.0, 0.0, 0.0, 0.0, 0.0) }
    (sat / n, val / n, body / n, dark / n, vivid / n)
}

fn main() {
    println!("pass,x,y,area,outcome,in_sat,in_val,ring_sat,ring_val,ring_body,ring_dark,ring_vivid");
    for root in std::env::args().skip(1) {
        let mut passes: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path())
            .filter(|p| p.join("frames/observation-00000001.png").exists() && p.join("visible-scan.json").exists()).collect();
        passes.sort();
        for pass in passes {
            let image = image::open(pass.join("frames/observation-00000001.png")).unwrap().to_rgb8();
            let scan: Value = serde_json::from_slice(&std::fs::read(pass.join("visible-scan.json")).unwrap()).unwrap();
            let rows = scan["visible_scan"]["rows"].as_array().cloned().unwrap_or_default();
            let name = pass.file_name().unwrap().to_string_lossy().to_string();
            for c in bsgo::visible_scan_vision::visible_rock_candidates(&image) {
                let clicked = rows.iter().find(|r| (r["point"][0].as_i64().unwrap() - c.x).abs() <= 30 && (r["point"][1].as_i64().unwrap() - c.y).abs() <= 30);
                let outcome = match clicked.and_then(|r| r["status"].as_str()) {
                    None => "-".to_string(),
                    Some("selection_unverified") => "miss".to_string(),
                    Some(s) => format!("hit:{s}"),
                };
                let [x0, y0, x1, y1] = c.box_;
                let m = ((x1 - x0).max(y1 - y0)).max(30);
                let inner = stats(&image, x0, y0, x1, y1, None);
                let ring = stats(&image, x0 - m, y0 - m, x1 + m, y1 + m, Some(c.box_));
                println!("{name},{},{},{},{outcome},{:.2},{:.0},{:.2},{:.0},{:.2},{:.2},{:.2}", c.x, c.y, c.area, inner.0, inner.1, ring.0, ring.1, ring.2, ring.3, ring.4);
            }
        }
    }
}
