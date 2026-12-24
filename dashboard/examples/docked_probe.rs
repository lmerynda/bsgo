// Scratch probe: the station's docked test and the flight speed read on frames.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let bar = bsgo::station::red_share(&bsgo::station::crop(&image, bsgo::station::BAR, bsgo::station::Anchor::Bottom, None));
        println!("{path}: docked {} bar_red {bar:.3} speed {:?}", bsgo::station::docked(Some(&image), None),
                 bsgo::hud_scale::read_speed(&image, 1.5124));
    }
}
