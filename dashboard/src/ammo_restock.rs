//! Ammo restock: one rocket-ammo rule for every farm, behind one on/off setting (`ammo_restock.py`).
//!
//! With the shared rocket pool (ammo_plates) below `below` rounds, rockets are bought in one
//! batch of `batch` rounds through the SWITCH AMMO panel: a right-click on a rocket slot opens
//! it, the square button left of Standard expands it, each click on the gold x20 buys 20
//! rounds for 2000 Tylium (a gun's x500: 12500), and a second right-click on the same slot closes it. Nothing is
//! clicked unless the image shows what that click needs. The buy clicks come at about 6-7 a
//! second with jitter in time and place; rounds that stop coming end the batch early. At
//! most one batch per `wait` seconds.
//!
//! Deviation: the image readers are reached through the `Vision` trait (`Pixels` reads real
//! frames) where Python's tests patched module functions. The jitter comes from a small
//! seeded generator, not Python's Mersenne Twister: only its spread matters.

use crate::ammo_plates::read_ammo;
use crate::auto_repair::detail;
use crate::pyjson::round_int;
use crate::weapon_slots::slot_centre;
use image::RgbImage;
use serde_json::{Map, Value, json};

pub use crate::auto_repair::RepairSetting as RestockSetting;

pub const SETTING_FILE: &str = "ammo-restock.json";
/// Native HUD px from the client's bottom-right corner (2560 x 1440 at HUD 0.8655).
pub const EXPAND: (f64, f64) = (517.6, 816.9);
pub const BUY: (f64, f64) = (158.3, 759.1);
pub const CLOSE: (f64, f64) = (92.4, 929.0);
pub const ROUNDS_PER_CLICK: i64 = 20;
/// Rocket panels list three kinds with Standard second; gun panels list five with Standard third
/// (live 2026-12-29 in Hatir), one row lower, and sell 500 rounds for 12500 Tylium a click.
pub const ROW: f64 = 48.2;
pub const GUN_ROUNDS_PER_CLICK: i64 = 500;
/// The panels of slots 4-8 stop at the screen edge, this much right of slot 3's (measured at slot 8).
pub const EDGE_SHIFT: f64 = 56.5;
/// The slot the panel points were measured from: the panel opens level with the right-clicked
/// slot, so another slot moves every point by the plates' height difference (live 2026-12-24 at
/// 4K: slot 2's panel sat 81 native px below slot 3's, and its restock read "no panel" six times).
pub const MEASURED_SLOT: u8 = 3;

/// `point` for the panel that `slot` opens.
pub fn at_slot(point: (f64, f64), slot: u8) -> (f64, f64) {
    (if slot > MEASURED_SLOT { point.0 - EDGE_SHIFT } else { point.0 },
     point.1 - (crate::weapon_slots::plate(MEASURED_SLOT).1 - crate::weapon_slots::plate(slot).1))
}

fn patch(image: &RgbImage, point: (f64, f64), scale: f64, radius: f64) -> Vec<[u8; 3]> {
    let (width, height) = (image.width() as f64, image.height() as f64);
    let (x, y) = (round_int(width - point.0 * scale), round_int(height - point.1 * scale));
    let r = 3.max(round_int(radius * scale));
    crate::ammo_plates::crop_rgb(image, x - r, y - r, x + r + 1, y + r + 1)
}

fn share(pixels: &[[u8; 3]], test: impl Fn(i64, i64, i64) -> bool) -> f64 {
    pixels.iter().filter(|p| test(p[0] as i64, p[1] as i64, p[2] as i64)).count() as f64 / pixels.len() as f64
}

/// The SWITCH AMMO panel shows: its red X and the Standard button's blue edge.
pub fn panel_open(image: &RgbImage, scale: f64, slot: u8) -> bool {
    let (close, expand) = (patch(image, at_slot(CLOSE, slot), scale, 10.0), patch(image, at_slot(EXPAND, slot), scale, 10.0));
    let red = share(&close, |r, g, b| r > 150 && g < 60 && b < 80);
    let blue = share(&expand, |r, _, b| b > 120 && b > r + 40);
    red > 0.08 && blue > 0.15
}

/// The gold x20 of the expanded Standard row shows.
pub fn buy_ready(image: &RgbImage, scale: f64, slot: u8) -> bool {
    gold(image, BUY, scale, slot)
}

fn gold(image: &RgbImage, point: (f64, f64), scale: f64, slot: u8) -> bool {
    let buy = patch(image, at_slot(point, slot), scale, 8.0);
    share(&buy, |r, g, b| r > 120 && g > 100 && b < 110 && r - b > 40) > 0.2
}

/// The open panel, still folded, is a gun's: a fifth row shows, which a rocket's panel does not have.
pub fn gun_panel(image: &RgbImage, scale: f64, slot: u8) -> bool {
    let fifth = patch(image, at_slot((EXPAND.0, EXPAND.1 - 3.0 * ROW), slot), scale, 10.0);
    share(&fifth, |r, _, b| b > 120 && b > r + 40) > 0.15
}

/// The gold x500 of a gun panel's expanded Standard row shows.
pub fn gun_buy_ready(image: &RgbImage, scale: f64, slot: u8) -> bool {
    gold(image, (BUY.0, BUY.1 - ROW), scale, slot)
}

/// What the restock reads off a captured client image.
pub trait Vision {
    type Image;
    fn size(&self, image: &Self::Image) -> (u32, u32);
    fn panel_open(&self, image: &Self::Image, scale: f64, slot: u8) -> bool;
    fn buy_ready(&self, image: &Self::Image, scale: f64, slot: u8) -> bool;
    fn read_ammo(&self, image: &Self::Image, scale: f64, slot: u8) -> Option<i64>;
    fn gun_panel(&self, _image: &Self::Image, _scale: f64, _slot: u8) -> bool {
        false
    }
    fn gun_buy_ready(&self, _image: &Self::Image, _scale: f64, _slot: u8) -> bool {
        false
    }
}

/// The real readers on real frames.
pub struct Pixels;

impl Vision for Pixels {
    type Image = RgbImage;
    fn size(&self, image: &RgbImage) -> (u32, u32) {
        image.dimensions()
    }
    fn panel_open(&self, image: &RgbImage, scale: f64, slot: u8) -> bool {
        panel_open(image, scale, slot)
    }
    fn buy_ready(&self, image: &RgbImage, scale: f64, slot: u8) -> bool {
        buy_ready(image, scale, slot)
    }
    fn read_ammo(&self, image: &RgbImage, scale: f64, slot: u8) -> Option<i64> {
        read_ammo(image, scale, slot)
    }
    fn gun_panel(&self, image: &RgbImage, scale: f64, slot: u8) -> bool {
        gun_panel(image, scale, slot)
    }
    fn gun_buy_ready(&self, image: &RgbImage, scale: f64, slot: u8) -> bool {
        gun_buy_ready(image, scale, slot)
    }
}

/// A small seeded generator (xorshift64*) with Python's `uniform` and `gauss` shapes.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    pub fn from_time() -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        Rng::new(nanos ^ ((std::process::id() as u64) << 32))
    }

    /// Uniform in [0, 1).
    pub fn random(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    pub fn gauss(&mut self, mu: f64, sigma: f64) -> f64 {
        let (u1, u2) = (1.0 - self.random(), self.random());
        mu + sigma * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

pub struct AmmoRestock<V: Vision = Pixels> {
    pub vision: V,
    pub enabled: Box<dyn Fn() -> bool + Send + Sync>,
    pub below: i64,
    pub batch: i64,
    pub rate: f64,
    pub wait: f64,
    pub settle: f64,
    pub read_every: i64,
    pub sleep: Box<dyn FnMut(f64) + Send>,
    pub rng: Rng,
    /// Time of the last attempt.
    pub last: Option<f64>,
    /// Batches bought.
    pub count: u64,
}

impl AmmoRestock<Pixels> {
    pub fn new() -> Self {
        AmmoRestock::with_vision(Pixels)
    }
}

impl Default for AmmoRestock<Pixels> {
    fn default() -> Self {
        AmmoRestock::new()
    }
}

pub type Click<'a> = &'a mut dyn FnMut(i64, i64, &str);
pub type Decide<'a> = &'a mut dyn FnMut(&str, Map<String, Value>);

impl<V: Vision> AmmoRestock<V> {
    /// Python's defaults: below 300, batch 2000, 6.5 clicks a second, wait 120 s, settle .8 s,
    /// read every 10 clicks, real sleeps.
    pub fn with_vision(vision: V) -> Self {
        AmmoRestock { vision, enabled: Box::new(|| true), below: 300, batch: 2000, rate: 6.5, wait: 120.0, settle: 0.8,
                      read_every: 10, sleep: Box::new(|s| std::thread::sleep(std::time::Duration::from_secs_f64(s.max(0.0)))),
                      rng: Rng::from_time(), last: None, count: 0 }
    }

    pub fn point(&mut self, size: (u32, u32), offset: (f64, f64), scale: f64, jitter: f64) -> (i64, i64) {
        let (x, y) = (size.0 as f64 - offset.0 * scale, size.1 as f64 - offset.1 * scale);
        let jx = self.rng.uniform(-jitter, jitter);
        let jy = self.rng.uniform(-jitter, jitter);
        (round_int(x + jx * scale), round_int(y + jy * scale))
    }

    fn slot_point(slot: u8, size: (u32, u32), scale: f64) -> (i64, i64) {
        let (x, y) = slot_centre(slot, size, scale);
        (round_int(x), round_int(y))
    }

    /// Buy a batch when the pool is low. `capture()` is a fresh client image, `click(x, y,
    /// button)` delivers one click and `decide(kind, detail)` journals. True when it tried.
    #[allow(clippy::too_many_arguments)]
    pub fn check(&mut self, ammo: &Value, scale: Option<f64>, slot: u8, now: f64,
                 capture: &mut dyn FnMut() -> V::Image, click: Click, decide: Decide) -> bool {
        let Some(pool) = ammo.as_i64().filter(|_| ammo.is_i64() || ammo.is_u64()) else { return false };
        let Some(scale) = scale.filter(|s| *s != 0.0) else { return false };
        if pool >= self.below || !(self.enabled)() {
            return false;
        }
        if self.last.is_some_and(|last| now - last < self.wait) {
            return false;
        }
        self.last = Some(now);
        let size = self.vision.size(&capture());
        let (x, y) = Self::slot_point(slot, size, scale);
        click(x, y, "right");
        (self.sleep)(self.settle);
        let mut image = capture();
        if !self.vision.panel_open(&image, scale, slot) {
            decide("restock_no_panel", detail(&[("ammo", ammo.clone())]));
            return true;
        }
        let guns = self.vision.gun_panel(&image, scale, slot);
        let (row, pack, price) = if guns { (ROW, GUN_ROUNDS_PER_CLICK, 12500) } else { (0.0, ROUNDS_PER_CLICK, 2000) };
        let standard = |point: (f64, f64)| at_slot((point.0, point.1 - row), slot);
        let ready = |vision: &V, image: &V::Image| if guns { vision.gun_buy_ready(image, scale, slot) }
            else { vision.buy_ready(image, scale, slot) };
        let (x, y) = self.point(size, standard(EXPAND), scale, 0.0);
        click(x, y, "left");
        (self.sleep)(self.settle);
        image = capture();
        let start = self.vision.read_ammo(&image, scale, slot);
        let (true, Some(start)) = (ready(&self.vision, &image), start) else {
            decide("restock_no_buy_button", detail(&[("ammo", ammo.clone()), ("read", json!(start))]));
            self.close(capture, click, scale, slot, decide);
            return true;
        };
        let wanted = (self.batch as f64 / pack as f64).ceil() as i64;
        let (mut clicks, mut last_read, mut stalled) = (0i64, start, 0);
        let mut reason = "bought";
        while clicks < wanted {
            if !ready(&self.vision, &image) {
                reason = "buy_button_gone";
                break;
            }
            let (x, y) = self.point(size, standard(BUY), scale, 4.0);
            click(x, y, "left");
            clicks += 1;
            // About 6-7 clicks a second, no two gaps alike.
            let gap = 0.09f64.max(self.rng.gauss(1.0 / self.rate, 0.035));
            (self.sleep)(gap);
            if clicks % self.read_every == 0 || clicks == wanted {
                (self.sleep)(0.25); // the plates catch up
                image = capture();
                if let Some(now_read) = self.vision.read_ammo(&image, scale, slot) {
                    stalled = if now_read <= last_read { stalled + 1 } else { 0 };
                    last_read = last_read.max(now_read);
                }
                if stalled >= 2 {
                    reason = "rounds_stopped"; // no Tylium left, or the button no longer buys
                    break;
                }
            }
        }
        image = capture();
        let final_read = self.vision.read_ammo(&image, scale, slot);
        let bought = final_read.unwrap_or(last_read) - start;
        self.count += 1;
        decide(&format!("restock_{reason}"), detail(&[("ammo", json!(final_read)), ("start", json!(start)), ("bought", json!(bought)),
                                                       ("clicks", json!(clicks)), ("tylium", json!(clicks * price)),
                                                       ("slot", json!(slot))]));
        self.close(capture, click, scale, slot, decide);
        true
    }

    /// A second right-click on the slot that opened the panel closes it.
    pub fn close(&mut self, capture: &mut dyn FnMut() -> V::Image, click: Click, scale: f64, slot: u8, decide: Decide) {
        let image = capture();
        if self.vision.panel_open(&image, scale, slot) {
            let (x, y) = Self::slot_point(slot, self.vision.size(&image), scale);
            click(x, y, "right");
            (self.sleep)(self.settle);
            if self.vision.panel_open(&capture(), scale, slot) {
                decide("restock_panel_left_open", Map::new());
            }
        }
    }
}
