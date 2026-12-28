// Probe: how far the reward lines' item words of full frames are from every known word, read as a run reads them (a match
// needs WORD_MATCH or less). word_probe [--template out.png] <hud scale> <frame.png>...
// --template also saves the lines' mean word as a new known word.
use bsgo::combat_log::{KNOWN_WORDS, TEMPLATES, WORD_MATCH, amount, ink, log_crop, read_rewards, word_shape, words};
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let out = (args[0] == "--template").then(|| args.drain(..2).nth(1).unwrap());
    let scale: Option<f64> = Some(args[0].parse().expect("a hud scale"));
    let mut shapes = Vec::new();
    for path in &args[1..] {
        let image = image::open(path).unwrap().to_rgb8();
        let (ink, _) = ink(&log_crop(&image, scale));
        for line in read_rewards(&image, scale) {
            let row = words(&ink, line.top, line.bottom);
            let (paid, at) = amount(&ink, line.top, line.bottom, &row, &TEMPLATES).expect("a reward line");
            let shape = word_shape(&ink.slice(line.top, line.bottom, row[at - 1].last().unwrap().1 + 1, row[at].last().unwrap().1)).unwrap();
            let far: Vec<String> = KNOWN_WORDS.iter().map(|(name, known)|
                format!("{name} {:.3}", known.iter().map(|k| k.difference(&shape)).fold(1., f64::min))).collect();
            println!("{path}: {paid} read as {:?} (match {WORD_MATCH}) | {}", line.item, far.join(", "));
            shapes.push(shape);
        }
    }
    if let Some(out) = out {
        let data = (0..shapes[0].data.len()).map(|i| (shapes.iter().map(|s| s.data[i]).sum::<f32>() / shapes.len() as f32 * 255.).round() as u8).collect();
        image::GrayImage::from_raw(shapes[0].width as u32, shapes[0].height as u32, data).unwrap().save(out).unwrap();
    }
}
