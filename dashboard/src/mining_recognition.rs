//! Saved-image HUD adapter with explicit unsupported mining observations (`mining_recognition.py`).
//!
//! There is no visual target locator, scan-transition recognizer, own-fire detector,
//! or resource/reward recognizer validated on the retained corpus. Expose these
//! gaps as unknown fields so a consumer cannot mistake their absence for a zero,
//! an empty asteroid, inactive weapons, or a successful mining result.

use crate::readiness::CYCLE_FIELDS;
use crate::recognition::{HudRecognizer, RecognitionResult, Sample};
use crate::state::FieldValue;
use indexmap::IndexMap;

pub const MINING_FIELDS: [&str; 4] = ["scan_result", "mining_active", "inventory", "inventory_conflict"];

pub struct MiningHudRecognizer {
    pub hud: HudRecognizer,
    pub capabilities: IndexMap<String, bool>,
}

impl MiningHudRecognizer {
    pub fn new(profile: &str, source_frame_size: Option<(u32, u32)>) -> Result<Self, String> {
        let hud = HudRecognizer::new(profile, source_frame_size)?;
        let capabilities = CYCLE_FIELDS.iter().map(|name| (name.to_string(),
            ["distance", "speed", "asteroid_selected", "target_identity", "target_portrait"].contains(name)
                && source_frame_size.is_none() && profile != "largehud-20261003")).collect();
        Ok(MiningHudRecognizer { hud, capabilities })
    }

    pub fn recognize(&self, sample: &dyn Sample) -> Result<RecognitionResult, String> {
        let mut result = self.hud.recognize(sample)?;
        for name in MINING_FIELDS {
            result.fields.insert(name.to_string(), FieldValue::invalid(sample.acquired_at(),
                Some(&format!("mining_recognizer_not_validated:{name}"))).map_err(|e| e.to_string())?);
        }
        Ok(result)
    }
}
