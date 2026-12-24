// Scratch probe: how well the COMMAND button's crop fits on hangar frames, as placed and best over small offsets and sizes.
use bsgo::{pil, station::{self, Anchor}};
fn main() {
    let known = station::learnt(&station::command_crop()).unwrap();
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let s = Some(station::scale_of(&image, None));
        let placed = station::correlation(&known, &station::grey_resized(&image, station::COMMAND_BOX, Anchor::Centre, s, known.width, known.height));
        let b = station::COMMAND_BOX;
        let (l, t) = station::point(&image, (b.0, b.1), Anchor::Centre, s);
        let (r, bt) = station::point(&image, (b.2, b.3), Anchor::Centre, s);
        let mut best = (f64::MIN, 0, 0, 0);
        for dx in -8..=8 { for dy in -8..=8 { for grow in (-12..=12).step_by(4) {
            let (w, h) = (r - l + grow, bt - t + grow * (bt - t) / (r - l));
            let seen = station::channel_mean(&pil::crop(&image, l + dx, t + dy, l + dx + w, t + dy + h));
            let small = pil::resize(&known, seen.width, seen.height, pil::Filter::Bicubic);
            let score = station::correlation(&small, &seen).unwrap_or(0.0);
            if score > best.0 { best = (score, dx, dy, grow); }
        }}}
        println!("{} scale {:.4} placed {placed:.3?} best {best:.3?} box {l},{t},{r},{bt}", &path[path.len().saturating_sub(34)..], s.unwrap());
    }
}
