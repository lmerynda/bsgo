// Probe: on saved frames, the scanned rocks a mining run would click and the ore read off the selected rock's marker.
// ore_probe <hud scale at 4K> <frame>...
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let scale: f64 = args[0].parse().unwrap();
    for path in &args[1..] {
        // Saved decision frames are half of 4K: back to the size the run read.
        let image = image::open(path).unwrap().to_rgb8();
        let image = image::imageops::resize(&image, 3840, 2160, image::imageops::FilterType::Triangle);
        bsgo::selected_scan_vision::reset_phase();
        // A label missed on one resampling phase is tried on the next.
        let marker = (0..3).find_map(|_| bsgo::selected_scan_vision::read_selected_marker(&image, true, Some(scale)).1);
        let rows = bsgo::visible_scan_vision::scanned_rocks(&image, None, 60);
        let rocks: Vec<String> = rows.iter().take(9).map(|r| format!("{}@{},{}:{}", r.resource, r.x, r.y, r.area)).collect();
        println!("{} | selected {:?} | {}", std::path::Path::new(path).file_name().unwrap().to_string_lossy(),
                 marker.map(|m| m.resource), rocks.join(" "));
    }
}
