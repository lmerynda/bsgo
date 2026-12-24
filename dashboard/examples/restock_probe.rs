// Scratch probe: whether the SWITCH AMMO panel reads as open for each slot on frames.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let open: Vec<String> = (1..=8u8).map(|slot| format!("{slot}:{}", bsgo::ammo_restock::panel_open(&image, 1.5124, slot))).collect();
        println!("{path}: {}", open.join(" "));
    }
}
