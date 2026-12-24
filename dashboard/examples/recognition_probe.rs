// Probe: seconds each part of the live recognizer takes on a saved frame (the 4K scan refusals, 2026-12-24).
use std::time::Instant;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let image = image::open(&path).unwrap().to_rgb8();
    let fonts = bsgo::recognition::load_hud_reader("largehud-20261003", None).unwrap().large().cloned().unwrap();
    let game_state: bsgo::game_state::GameStateReader<()> = bsgo::game_state::GameStateReader::new(fonts);
    let selected = bsgo::selected_target::SelectedTargetReader::new(&game_state.reader);
    let scaled = bsgo::hud_scale::ScaledHudReader::default();
    compare_blur(&image);
    scene_parts(&image);
    for _ in 0..2 {
        let t = Instant::now();
        let (scale, _) = bsgo::hud_scale::detect_scale(&image);
        let a = t.elapsed().as_secs_f64();
        let s = scale.unwrap_or(1.5124);
        let t = Instant::now();
        let read = scaled.read(&image, s);
        let b = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = scaled.target(&image, s);
        let b2 = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = bsgo::hud_scale::read_speed(&image, s);
        let b3 = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = selected.read(&image, Some(s));
        let c = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = bsgo::squad_targets::read_squad_targets(&image, Some(s));
        let d = t.elapsed().as_secs_f64();
        println!("scale {scale:?} detect {a:.3} scaled_read {b:.3} (target {b2:.3} speed {b3:.3}) selected {c:.3} squad {d:.3} speed={} hull={}",
                 read["speed"], read["hull_current"]);
    }
}

#[allow(dead_code)]
fn scene_parts(image: &image::RgbImage) {
    for _ in 0..2 {
        let t = Instant::now();
        let rocks = bsgo::visible_scan_vision::visible_rock_candidates(image);
        let a = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = bsgo::visible_scan_vision::view_fingerprint(image);
        let b = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = bsgo::selected_scan_vision::read_selected_marker(image, true, Some(1.5124));
        let c = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let _ = bsgo::dialogs::dialog_shown(Some(image), Some(1.5124));
        let d = t.elapsed().as_secs_f64();
        println!("rocks {a:.3} ({} found) fingerprint {b:.3} marker {c:.3} dialog {d:.3}", rocks.len());
    }
}

/// The per-pixel window sum box_blur used before 2026-12-24, to check the running sum gives the same bytes.
#[allow(dead_code)]
fn naive_blur(plane: &bsgo::pil::Plane, float_radius: f64) -> bsgo::pil::Plane {
    let rows = |p: &bsgo::pil::Plane| {
        let radius = float_radius as i64;
        let ww = ((1u64 << 24) as f64 / (float_radius * 2.0 + 1.0)) as u64;
        let fw = ((1u64 << 24) - (radius as u64 * 2 + 1) * ww) / 2;
        let last = p.width as i64 - 1;
        let mut out = bsgo::pil::Plane::new(p.width, p.height);
        for y in 0..p.height {
            let row = &p.data[y * p.width..(y + 1) * p.width];
            let at = |i: i64| row[i.clamp(0, last) as usize] as u64;
            for x in 0..p.width as i64 {
                let acc: u64 = (x - radius..=x + radius).map(at).sum();
                let bulk = acc * ww + (at(x - radius - 1) + at(x + radius + 1)) * fw;
                out.data[y * p.width + x as usize] = ((bulk + (1 << 23)) >> 24) as u8;
            }
        }
        out
    };
    let t = |p: &bsgo::pil::Plane| {
        let mut out = bsgo::pil::Plane::new(p.height, p.width);
        for y in 0..p.height { for x in 0..p.width { out.data[x * p.height + y] = p.data[y * p.width + x]; } }
        out
    };
    t(&rows(&t(&rows(plane))))
}

#[allow(dead_code)]
fn compare_blur(image: &image::RgbImage) {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let plane = bsgo::pil::Plane { width: w, height: h, data: image.pixels().map(|p| p.0[0].max(p.0[1]).max(p.0[2])).collect() };
    for radius in [36.0, 24.0, 2.5, 0.7, 1.0] {
        let t = Instant::now();
        let fast = bsgo::pil::box_blur(&plane, radius);
        let a = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let slow = naive_blur(&plane, radius);
        let b = t.elapsed().as_secs_f64();
        println!("radius {radius}: same={} fast {a:.3} naive {b:.3}", fast.data == slow.data);
    }
}
