//! Notice when the in-game HUD no longer sits where the native profile measured it (`hud_layout.py`).
//!
//! The enlarged-HUD profile reads fixed boxes. If the player rescales the HUD in
//! the game, every box misses its text and each reader only reports "unreadable".
//! Per frame two independent anchors on the own-ship panel decide: a readable hull or
//! energy ratio (the layout matches), else the top edge of the own ship's red hull bar.
//! A frame with neither anchor is unverified, not a mismatch. The mismatch is reported
//! only after several consecutive mismatching fresh frames and clears on the first match.
//!
//! Deviation: the monitor's capture context is any `PartialEq + Clone` type.

use crate::hud_reader::Box4;
use crate::np::split_consecutive;
use crate::pil;
use image::RgbImage;
use serde_json::{Map, Value, json};

pub const REQUIRED_FRAMES: u32 = 3;
pub const BAR_TOP_OFFSET: i64 = 6; // measured: native red hull bar top = hull_box top + 6
pub const BAR_TOP_TOLERANCE: i64 = 5; // native frames measured 91-98 for an expected 94
pub const STRIP_WIDTH: i64 = 40; // bar's left end, inside hull_box
pub const SEARCH_ROWS: i64 = 60; // rows searched above and below the expected bar top
pub const MESSAGE: &str = "The game's HUD scale changed, so Wingman cannot read the ship and target \
panels. Set the in-game HUD scale back to the large HUD it was calibrated for.";

/// Top row of the own ship's red hull bar near its calibrated column, or None.
pub fn hull_bar_top(image: &RgbImage, hull_box: Box4) -> Option<i64> {
    let expected = hull_box.1 + BAR_TOP_OFFSET;
    let top = (expected - SEARCH_ROWS).max(0);
    let left = hull_box.0;
    let rgb = pil::crop(image, left, top, left + STRIP_WIDTH, expected + SEARCH_ROWS);
    let width = rgb.width() as usize;
    let rows: Vec<usize> = (0..rgb.height() as usize)
        .filter(|&y| {
            let red = (0..width).filter(|&x| {
                let [r, g, b] = rgb.get_pixel(x as u32, y as u32).0.map(|c| c as i32);
                r >= 90 && r >= 2 * g + 20 && r >= 2 * b + 10
            }).count();
            red as f64 / width as f64 >= 0.6
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    // The bar is a band of rows; a lone red row is a border or scenery.
    split_consecutive(&rows, 1).into_iter().find(|run| run.len() >= 3).map(|run| run[0] as i64 + top)
}

/// "match", "mismatch" or "unverified" for one native frame, with its evidence.
pub fn frame_verdict(image: &RgbImage, hull_box: Box4, telemetry: Option<&Map<String, Value>>) -> (&'static str, Map<String, Value>) {
    let expected = hull_box.1 + BAR_TOP_OFFSET;
    let readable = telemetry.is_some_and(|t| {
        t.get("hull_current").is_some_and(|v| !v.is_null()) || t.get("energy_current").is_some_and(|v| !v.is_null())
    });
    let mut evidence = Map::new();
    evidence.insert("expected_hull_bar_top".into(), json!(expected));
    evidence.insert("hull_bar_top".into(), Value::Null);
    evidence.insert("ship_ratio_readable".into(), json!(readable));
    if readable {
        return ("match", evidence);
    }
    let found = hull_bar_top(image, hull_box);
    evidence.insert("hull_bar_top".into(), json!(found));
    match found {
        None => ("unverified", evidence),
        Some(found) => (if (found - expected).abs() <= BAR_TOP_TOLERANCE { "match" } else { "mismatch" }, evidence),
    }
}

/// Count consecutive mismatching fresh frames from one capture context.
pub struct HudLayoutMonitor<C> {
    pub hull_box: Box4,
    pub required: u32,
    context: Option<C>,
    sequence: Option<i64>,
    count: u32,
    flagged: bool,
}

impl<C: PartialEq + Clone> HudLayoutMonitor<C> {
    pub fn new(hull_box: Box4, required: u32) -> Self {
        HudLayoutMonitor { hull_box, required, context: None, sequence: None, count: 0, flagged: false }
    }

    pub fn reset(&mut self) {
        self.context = None;
        self.sequence = None;
        self.count = 0;
        self.flagged = false;
    }

    pub fn update(&mut self, image: &RgbImage, telemetry: Option<&Map<String, Value>>, context: Option<C>, sequence: Option<i64>) -> Map<String, Value> {
        if context != self.context {
            self.reset();
            self.context = context;
        }
        let (verdict, evidence) = frame_verdict(image, self.hull_box, telemetry);
        if sequence.is_none() || self.sequence.is_none() || sequence > self.sequence {
            self.sequence = sequence;
            match verdict {
                "match" => {
                    self.count = 0;
                    self.flagged = false;
                }
                "mismatch" => {
                    self.count = self.required.min(self.count + 1);
                    self.flagged = self.flagged || self.count >= self.required;
                }
                // A gap of unverified frames restarts the confirmation.
                _ if !self.flagged => self.count = 0,
                _ => {}
            }
        }
        self.status(verdict, Some(evidence))
    }

    pub fn status(&self, verdict: &str, evidence: Option<Map<String, Value>>) -> Map<String, Value> {
        let status = if self.flagged { "mismatch" } else if verdict == "match" { "match" } else if self.count > 0 { "confirming" } else { "unverified" };
        let mut out = Map::new();
        out.insert("status".into(), json!(status));
        out.insert("reason".into(), if self.flagged { json!("hud_layout_mismatch") } else { Value::Null });
        out.insert("message".into(), if self.flagged { json!(MESSAGE) } else { Value::Null });
        out.insert("frame_verdict".into(), json!(verdict));
        out.insert("consecutive_mismatch_frames".into(), json!(self.count));
        out.insert("required_frames".into(), json!(self.required));
        out.extend(evidence.unwrap_or_default());
        out
    }
}
