// Scratch probe: a sector card's border and Beacon row: card_probe <hud scale> <click x> <click y> <frame>...
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| args[i].parse::<f64>().expect("a number");
    let (scale, at) = (number(0), Some((number(1), number(2))));
    for path in &args[3..] {
        let image = image::open(path).unwrap().to_rgb8();
        println!("{path}: card {} beacon {:?}", bsgo::galaxy_map::card_shown(Some(&image), at, scale),
                 bsgo::galaxy_map::beacon_point(Some(&image), at, scale));
    }
}
