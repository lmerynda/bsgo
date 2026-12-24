// Scratch probe: the friendly name labels select_outpost would click: friendly_probe <hud scale> <frame>...
fn main() {
    let mut args = std::env::args().skip(1);
    let scale: f64 = args.next().expect("hud scale").parse().expect("hud scale");
    for path in args {
        let image = image::open(&path).unwrap().to_rgb8();
        println!("{path}: names {:?}", bsgo::station::friendly_names(&image, scale));
    }
}
