// Scratch probe: where the NOTIFICATION dialog's Ok is read on frames.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        println!("{path}: {:?}", bsgo::notification::ok_button(&image, 1.5124));
    }
}
