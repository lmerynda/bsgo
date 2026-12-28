// Probe: how far the top bar's outpost word is from "REPAIRING:" (destroyed at WORD_MATCH or less).
// outpost_probe [--template] <frame.png>...   --template saves the first frame's word as the known one.
use bsgo::sector::{from_repairing, outpost_destroyed, outpost_word, read_sector, repairing_path};
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "--template" {
        args.remove(0);
        let word = outpost_word(&image::open(&args[0]).unwrap().to_rgb8()).expect("an outpost word");
        let data = word.data.iter().map(|v| (v * 255.).round() as u8).collect();
        image::GrayImage::from_raw(word.width as u32, word.height as u32, data).unwrap().save(repairing_path()).unwrap();
    }
    for path in &args {
        let image = image::open(path).unwrap().to_rgb8();
        println!("{} {:?} {:?} destroyed {}", read_sector(&image, None).unwrap_or_default(), image.dimensions(), from_repairing(&image), outpost_destroyed(&image));
    }
}
