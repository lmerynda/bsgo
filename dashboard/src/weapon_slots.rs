//! Weapon slots in the lower-right HUD, read at the measured HUD scale (`weapon_slots.py`).
//!
//! A fixed layout anchored to the client's bottom-right corner: slots 1-3 down the left
//! side of the ship, 4-5 on top, and 6-8 down the right side. Per slot:
//! - `active`: a white hexagon outline means the slot's autofire is on;
//! - `in_arc`: with a target selected, a slot that can reach it is lit gold;
//! - `reach`: mining-laser icons are striped red when the laser cannot hit the target.
//! `slot_centre` is where a slot is clicked (ammo restock).
//!
//! A slot whose box leaves the image reads all false, as Python's shape check did
//! (numpy's negative-index wrap for boxes wholly past the top-left is not reproduced).

use image::RgbImage;
use std::collections::BTreeMap;

/// Ammo-plate centres, native px from the bottom-right corner.
pub const PLATES: [(u8, (f64, f64)); 8] = [(1, (490.1, 242.3)), (2, (490.1, 326.0)), (3, (490.1, 408.7)), (4, (408.1, 501.1)),
                                           (5, (315.7, 501.1)), (6, (231.3, 408.7)), (7, (231.3, 326.0)), (8, (231.3, 242.3))];
/// The hexagon centre is up and left of its plate's digits.
pub const PLATE_TO_HEX: (f64, f64) = (4.4, 7.9);
/// Outline ring radii, native px.
pub const RING: (f64, f64) = (26.0, 36.0);
pub const ACTIVE_RING: f64 = 0.2;
pub const GOLD_RATIO: f64 = 0.72;
pub const STRIPES: f64 = 0.22;
pub const SIDES: [(&str, &[u8]); 2] = [("left", &[1, 2, 3]), ("right", &[6, 7, 8])];

pub fn plate(slot: u8) -> (f64, f64) {
    PLATES.iter().find(|(s, _)| *s == slot).map(|(_, p)| *p).unwrap_or_else(|| panic!("no weapon slot {slot}"))
}

/// Where slot `slot`'s hexagon is, in client pixels.
pub fn slot_centre(slot: u8, size: (u32, u32), scale: f64) -> (f64, f64) {
    let (dx, dy) = plate(slot);
    (size.0 as f64 - (dx + PLATE_TO_HEX.0) * scale, size.1 as f64 - (dy + PLATE_TO_HEX.1) * scale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotState {
    pub active: bool,
    pub in_arc: bool,
    pub reach: bool,
}

/// {slot: state} for slots 1-8.
pub fn slot_states(image: &RgbImage, scale: f64) -> BTreeMap<u8, SlotState> {
    let (width, height) = (image.width() as i64, image.height() as i64);
    let radius = crate::pyjson::round_int((RING.1 + 4.0) * scale);
    let mut states = BTreeMap::new();
    for (slot, _) in PLATES {
        let (cx, cy) = slot_centre(slot, (width as u32, height as u32), scale);
        let (x0, y0) = (crate::pyjson::round_int(cx) - radius, crate::pyjson::round_int(cy) - radius);
        if radius <= 0 || x0 < 0 || y0 < 0 || x0 + 2 * radius > width || y0 + 2 * radius > height {
            states.insert(slot, SlotState::default());
            continue;
        }
        let (mut ring_n, mut ring_white) = (0u64, 0u64);
        let (mut inner_n, mut inner_r, mut inner_g) = (0u64, 0i64, 0i64);
        let (mut icon_n, mut icon_striped) = (0u64, 0u64);
        for yy in -radius..radius {
            for xx in -radius..radius {
                let p = image.get_pixel((x0 + xx + radius) as u32, (y0 + yy + radius) as u32).0;
                let (r, g, b) = (p[0] as i64, p[1] as i64, p[2] as i64);
                let distance = (xx as f64).hypot(yy as f64);
                if distance > RING.0 * scale && distance < RING.1 * scale {
                    ring_n += 1;
                    ring_white += (r.min(g).min(b) > 215) as u64;
                }
                if distance < 24.0 * scale && (yy as f64) < -10.0 * scale {
                    inner_n += 1;
                    inner_r += r;
                    inner_g += g;
                }
                if ((xx.abs()) as f64) < 28.0 * scale && ((yy.abs()) as f64) < 28.0 * scale {
                    icon_n += 1;
                    icon_striped += (r > 120 && (g as f64) < 0.45 * r as f64) as u64;
                }
            }
        }
        // Integer sums are exact in float64, so these equal numpy's means.
        let mean = |sum: i64| sum as f64 / inner_n as f64;
        states.insert(slot, SlotState {
            active: ring_white as f64 / ring_n as f64 > ACTIVE_RING,
            in_arc: mean(inner_g) > GOLD_RATIO * mean(inner_r),
            reach: (icon_striped as f64 / icon_n as f64) < STRIPES,
        });
    }
    states
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SideState {
    pub active: bool,
    pub in_arc: bool,
}

/// Per side: any slot firing, and whether the selected target is in that side's arc (two of
/// its slots, or all of a side with fewer).
pub fn side_states(slots: &BTreeMap<u8, SlotState>, sides: &[(&str, &[u8])]) -> Vec<(String, SideState)> {
    sides.iter().map(|(side, keys)| {
        let in_arc = keys.iter().filter(|s| slots[s].in_arc).count();
        (side.to_string(), SideState {
            active: keys.iter().any(|s| slots[s].active),
            in_arc: !keys.is_empty() && in_arc >= 2.min(keys.len()),
        })
    }).collect()
}
