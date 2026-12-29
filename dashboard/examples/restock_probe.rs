// Scratch probe: what the SWITCH AMMO panel reads as for each slot on frames.
use bsgo::ammo_restock::{buy_ready, gun_buy_ready, gun_panel, panel_open};

fn main() {
    for path in std::env::args().skip(1) {
        let image = image::open(&path).unwrap().to_rgb8();
        let scale = bsgo::hud_scale::detect_scale(&image).0.unwrap_or(image.height() as f64 / 1665.0);
        println!("{path} (HUD {scale:.4})");
        for slot in 1..=8u8 {
            println!("  {slot}: open {} guns {} rockets-buy {} guns-buy {}", panel_open(&image, scale, slot),
                     gun_panel(&image, scale, slot), buy_ready(&image, scale, slot), gun_buy_ready(&image, scale, slot));
        }
    }
}
