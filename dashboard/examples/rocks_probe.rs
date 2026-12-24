// Probe: the rock proposals a scan pass would click on a saved frame, as x,y,area;... (for marking).
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let image = image::open(&path).unwrap().to_rgb8();
    let t = std::time::Instant::now();
    let rows = bsgo::visible_scan_vision::visible_rock_candidates(&image);
    eprintln!("{} proposals in {:.3} s", rows.len(), t.elapsed().as_secs_f64());
    println!("{}", rows.iter().enumerate().map(|(i, r)| format!("{},{},1,{}:{}", r.x, r.y, i, r.area)).collect::<Vec<_>>().join(";"));
}
