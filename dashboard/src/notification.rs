//! The game's NOTIFICATION dialog: a dark box at the centre with a red Ok button, modal over the
//! view (live 2026-12-24 in Gemino: "Hold full - item moved to Locker" after a kill's loot, again
//! after each later kill; it hid the centre of the view from the farm).
//!
//! Read by two flat patches of the box (15, 15, 15) and the button's flat red (113, 36, 36), at
//! native HUD px from the client's centre, measured at 4K and HUD 1.5124.

use image::RgbImage;

/// Native px from the client centre.
pub const OK: (f64, f64) = (263.0, 126.0);
/// The button's flat red right of its white "Ok".
const BUTTON: (f64, f64) = (325.0, 126.0);
const BODY: [(f64, f64); 2] = [(-145.0, -20.0), (119.0, 46.0)];

fn share(image: &RgbImage, point: (f64, f64), scale: f64, radius: f64, test: impl Fn(i64, i64, i64) -> bool) -> f64 {
    let (cx, cy) = (image.width() as f64 / 2.0 + point.0 * scale, image.height() as f64 / 2.0 + point.1 * scale);
    let r = (radius * scale).round().max(2.0) as i64;
    let (mut hit, mut total) = (0, 0);
    for y in cy as i64 - r..=cy as i64 + r {
        for x in cx as i64 - r..=cx as i64 + r {
            if x < 0 || y < 0 || x >= image.width() as i64 || y >= image.height() as i64 {
                continue;
            }
            let p = image.get_pixel(x as u32, y as u32).0;
            total += 1;
            hit += test(p[0] as i64, p[1] as i64, p[2] as i64) as i64;
        }
    }
    if total == 0 { 0.0 } else { hit as f64 / total as f64 }
}

/// Where to click Ok when the dialog shows, in client px.
pub fn ok_button(image: &RgbImage, scale: f64) -> Option<(i64, i64)> {
    let red = share(image, BUTTON, scale, 6.0, |r, g, b| (95..=135).contains(&r) && (20..=55).contains(&g) && (20..=55).contains(&b));
    let body = BODY.iter().all(|&point| share(image, point, scale, 10.0, |r, g, b| r.max(g).max(b) < 26 && r.max(g).max(b) - r.min(g).min(b) < 6) > 0.85);
    (red > 0.7 && body).then(|| ((image.width() as f64 / 2.0 + OK.0 * scale).round() as i64,
                                  (image.height() as f64 / 2.0 + OK.1 * scale).round() as i64))
}
