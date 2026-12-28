// The ship's coordinates read off the sector map's bottom bar on full frames, as fly_to reads them.
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        println!("{path}: {:?}", bsgo::system_map::coordinates(&image));
    }
}
