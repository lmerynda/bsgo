// The top bar's sector read and its match in the galaxy on frames; `--learn NAME` first adds each
// frame's letters to dashboard/assets/sector-font.json.
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--learn") {
        let name = args[1].clone();
        for path in args.drain(..).skip(2) {
            let image = image::open(&path).unwrap().to_rgb8();
            bsgo::sector::learn(&[(image, name.clone())], &bsgo::sector::font_path()).unwrap();
        }
        return;
    }
    for path in args {
        let image = image::open(&path).unwrap().to_rgb8();
        let read = bsgo::sector::read_sector(&image, None);
        println!("{path}: read {read:?} sector {:?} outpost line {:?}", bsgo::galaxy_map::known_sector(read.as_deref()),
                 bsgo::sector::outpost_start(&image));
    }
}
