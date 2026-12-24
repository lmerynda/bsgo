// Scratch probe: the station scale measured on the bar against the height rule, and what the hangar check reads with each.
use bsgo::station::{self, Anchor};
fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let rule = image.height() as f64 / 1665.0;
        let small = bsgo::pil::resize_rgb(&image, 1920, 1080, bsgo::pil::Filter::Bicubic);
        println!("  1080: rule {:.6} bar {:?}", 1080.0 / 1665.0, station::bar_scale(&small));
        println!("  names {:?}", ["Hel", "Jormung", "Nidhogg", "Fenrir"].map(|s| (s, station::name_score(&image, s, None, &station::names()))));
        println!("  hangar button {:?} slots {:?}", station::point(&image, station::HANGAR, Anchor::Bottom, None), station::slots().iter().map(|s| station::point(&image, *s, Anchor::Centre, None)).collect::<Vec<_>>());
        println!("{path}: rule {rule:.4} bar {:?} used {:.4} open {}", station::bar_scale(&image), station::scale_of(&image, None), station::hangar_open(Some(&image), None));
        for scale in [Some(rule), station::bar_scale(&image)].into_iter().flatten() {
            let rails = station::RAILS.map(|r| station::rail_share(&station::crop(&image, r, Anchor::Centre, Some(scale))));
            println!("  at {scale:.4}: rails {rails:.2?} name {:.3} open {} shop {}", station::share_over(&station::name_crop(&image, Some(scale)), 180), station::hangar_open(Some(&image), Some(scale)),
                     bsgo::gear::shop_open(Some(&image), Some(scale), &bsgo::gear::crops()));
        }
    }
}
