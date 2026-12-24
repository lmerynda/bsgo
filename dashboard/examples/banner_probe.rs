// Probe: share of near-white pixels in the "enter the sector" banner's countdown band, per frame.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let k = image.height() as f64 / 2160.0;
        let (cx, h) = (image.width() as f64 / 2.0, image.height() as f64);
        let _ = h;
        let mut row = Vec::new();
        for (x0, y0, x1, y1) in [(-190.0, 570.0, 190.0, 665.0), (-610.0, 430.0, 610.0, 530.0)] {
            let (l, t, r, b) = ((cx + x0 * k) as u32, (y0 * k) as u32, (cx + x1 * k) as u32, (y1 * k) as u32);
            let (mut on, mut n) = (0, 0);
            for y in t..b { for x in l..r { let p = image.get_pixel(x, y); n += 1; if p[0].min(p[1]).min(p[2]) > 200 { on += 1; } } }
            row.push(on as f64 / n as f64);
        }
        println!("{:.4} {:.4} {path}", row[0], row[1]);
    }
}
