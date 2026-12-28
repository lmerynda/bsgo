// Probe: what a scan run would do on saved frames: rocks proposed, where it would fly, where it would click to turn.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let rocks = bsgo::visible_scan_vision::visible_rock_candidates(&image).len();
        let heading = bsgo::field_scan::along_the_belt()(&image);
        let turn = bsgo::visible_scan_vision::turn_point(&image);
        let text = |v: Option<serde_json::Value>| v.map_or("none".into(), |v| v.to_string());
        println!("{path}: rocks {rocks}, heading {}, turn {}", text(heading), text(turn));
    }
}
