//! Select observation geometry from a discovered physical game client size (`startup_layout.py`).
//!
//! Dimensions do not identify HUD scale. The enlarged-HUD profile remains explicit.
//! At other sizes the startup calibration measures the HUD scale (hud_scale.rs);
//! once confirmed, the scaled readers publish the routine fields and the routines
//! in SCALED_ROUTINES may run. Until then the older region registration across
//! fresh captures supplies experimental observation only.
//!
//! Deviations: `StartupLayout::new` validates positive sizes (Python also rejected non-int
//! values, which the type excludes); the recognizer is called as `recognize(&mut self, sample)`
//! and returns its sample's image error, as Python raised it; a failed mining read is reasoned
//! "mining_recognition_failed: <error message>" (Python named the exception class); every
//! `Sample` carries an acquisition sequence, so the "capture_identity_required_for_calibration"
//! branch cannot arise; capture contexts are tuples (`Context`, `ScaleContext`) with the
//! geometry as its plain JSON value.

use crate::hud_calibration::HudAnchorCalibrator;
use crate::hud_layout::{HudLayoutMonitor, REQUIRED_FRAMES};
use crate::hud_scale::{HudScaleTracker, ScaledHudReader};
use crate::game_state::GameStateReader;
use crate::mining_recognition::{MINING_FIELDS, MiningHudRecognizer};
use crate::recognition::{HUD_FIELDS, RecognitionResult, Sample, load_hud_reader};
use crate::selected_target::SelectedTargetReader;
use crate::squad_targets::read_squad_targets;
use crate::state::FieldValue;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub const PROFILE: &str = "largehud-20261003";
pub const CALIBRATED_SIZE: (u32, u32) = (2560, 1440);
/// A measured HUD factor this near 1 is the native large HUD (the card pins it to ~0.1%).
pub const NATIVE_BAND: f64 = 0.005;
/// Routines whose readings all have scaled readers (hud_scale.rs), so they may
/// run at any client size once the startup calibration confirms the HUD factor.
pub const SCALED_ROUTINES: [&str; 12] = ["npc_fight", "scan_selected", "auto_scan_selected", "scan_nearby_unscanned", "scan_field",
                                         "auto_mine", "spectris_farm", "ship_change", "travel", "fly_to", "ui_probe", "gear_change"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupLayout {
    pub client_size: (u32, u32),
}

impl StartupLayout {
    pub fn new(client_size: (u32, u32)) -> Result<Self, String> {
        if client_size.0 == 0 || client_size.1 == 0 {
            return Err("invalid_game_client_dimensions".into());
        }
        Ok(StartupLayout { client_size })
    }

    pub fn mode(&self) -> &'static str {
        if self.client_size == CALIBRATED_SIZE { "native" } else { "auto_calibration" }
    }

    pub fn control_supported(&self) -> bool {
        self.mode() == "native"
    }

    pub fn control_reason(&self) -> Option<&'static str> {
        (!self.control_supported()).then_some("game_client_dimensions_not_control_validated")
    }

    /// Routines allowed here although the client size is not the native one.
    pub fn scaled_routines(&self) -> &'static [&'static str] {
        if self.control_supported() { &[] } else { &SCALED_ROUTINES }
    }

    pub fn input_supported(&self) -> bool {
        self.control_supported() || !self.scaled_routines().is_empty()
    }

    pub fn routine_supported(&self, name: &str) -> bool {
        self.control_supported() || self.scaled_routines().contains(&name)
    }

    pub fn metadata(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("discovery".into(), json!("physical_client_rectangle"));
        out.insert("client_size".into(), json!([self.client_size.0, self.client_size.1]));
        out.insert("calibrated_size".into(), json!([CALIBRATED_SIZE.0, CALIBRATED_SIZE.1]));
        out.insert("profile".into(), json!(PROFILE));
        out.insert("mode".into(), json!(self.mode()));
        out.insert("registration_required".into(), json!(!self.control_supported()));
        out.insert("control_supported".into(), json!(self.control_supported()));
        out.insert("control_reason".into(), json!(self.control_reason()));
        out.insert("scaled_routines".into(), json!(self.scaled_routines()));
        out
    }
}

/// A capture's identity: (session epoch, layout, frame size, geometry, source id).
pub type Context = (u64, String, (u32, u32), Option<Value>, Option<String>);
/// The HUD factor's window: (layout, frame size, geometry).
pub type ScaleContext = (String, (u32, u32), Option<Value>);

/// The image handed to the mining reader: the source frame, or its registered canvas.
struct Normalized {
    layout: String,
    acquired_at: f64,
    image: RgbImage,
}

impl Sample for Normalized {
    fn layout(&self) -> &str {
        &self.layout
    }
    fn acquired_at(&self) -> f64 {
        self.acquired_at
    }
    fn session_epoch(&self) -> u64 {
        0
    }
    fn acquisition_sequence(&self) -> u64 {
        0
    }
    fn window_id(&self) -> String {
        "unknown".into()
    }
    fn image(&self) -> Result<RgbImage, String> {
        Ok(self.image.clone())
    }
    fn diagnostic_source(&self) -> crate::diagnostics::FrameSource {
        crate::diagnostics::FrameSource::Native { width: self.image.width(), height: self.image.height(),
                                                  rgb: Arc::from(self.image.as_raw().as_slice()) }
    }
}

fn valid(value: Value, at: f64) -> Result<FieldValue, String> {
    FieldValue::new(value, at).map_err(|e| e.to_string())
}

fn invalid(at: f64, reason: Option<&str>) -> Result<FieldValue, String> {
    FieldValue::invalid(at, reason).map_err(|e| e.to_string())
}

/// Compose independent game observation and asteroid-specific calibration.
///
/// Ship instruments read the original image before target registration. Their
/// display readings never replace the validated fields consumed by routines.
pub struct StartupHudRecognizer {
    pub layout: StartupLayout,
    pub reader: Option<MiningHudRecognizer>,
    pub mining_enabled_provider: Box<dyn Fn() -> bool + Send>,
    pub profile: String,
    pub calibrator: HudAnchorCalibrator<Context>,
    pub game_state: GameStateReader<Context>,
    pub selected_target: SelectedTargetReader,
    pub hud_layout: HudLayoutMonitor<Context>,
    pub hud_scale: Arc<HudScaleTracker<ScaleContext>>,
    pub scaled: ScaledHudReader,
}

impl StartupHudRecognizer {
    /// `hud_scale`: the window's shared startup calibration (HudScaleTracker).
    pub fn new(client_size: (u32, u32), profile: &str, mining_enabled_provider: Box<dyn Fn() -> bool + Send>,
               hud_scale: Option<Arc<HudScaleTracker<ScaleContext>>>) -> Result<Self, String> {
        if profile != PROFILE {
            return Err("startup_requires_explicit_large_hud_profile".into());
        }
        let layout = StartupLayout::new(client_size)?;
        let fonts = load_hud_reader(profile, None)?.large().cloned().ok_or("the large-HUD profile has no large reader")?;
        let game_state = GameStateReader::new(fonts.clone());
        let selected_target = SelectedTargetReader::new(&game_state.reader);
        Ok(StartupHudRecognizer {
            layout, reader: None, mining_enabled_provider, profile: profile.into(),
            calibrator: HudAnchorCalibrator::new(fonts.clone()),
            hud_layout: HudLayoutMonitor::new(fonts.box_named("hull_box"), REQUIRED_FRAMES),
            game_state, selected_target,
            hud_scale: hud_scale.unwrap_or_default(),
            scaled: ScaledHudReader::default(),
        })
    }

    fn mining_reader(&mut self) -> Result<&MiningHudRecognizer, String> {
        if self.reader.is_none() {
            self.reader = Some(MiningHudRecognizer::new(&self.profile, None)?);
        }
        Ok(self.reader.as_ref().unwrap())
    }

    pub fn recognize(&mut self, sample: &dyn Sample) -> Result<RecognitionResult, String> {
        let at = sample.acquired_at();
        let source_image = sample.image()?;
        let source_size = source_image.dimensions();
        let mut reason: Option<String> = if sample.layout() != self.profile {
            Some("layout_profile_mismatch".into())
        } else if source_size != self.layout.client_size {
            Some("startup_client_dimensions_changed".into())
        } else {
            None
        };
        let source_reason = reason.clone();
        let geometry = sample.geometry();
        let context: Context = (sample.session_epoch(), sample.layout().to_string(), source_size, geometry.clone(), sample.source_id());
        let sequence = sample.acquisition_sequence() as i64;
        // The upper-left HUD at a factor measured per frame and confirmed across
        // frames. At the native size the profile's boxes serve unless the game
        // draws its HUD at another factor (its HUD now follows the window height:
        // 0.866 at 2560 x 1440 on 2026-10-26); then the scaled readers do.
        // The factor also replaces the guessed scales of the ship and mining searches.
        let (mut scale, mut scaled): (Option<f64>, Option<Map<String, Value>>) = (None, None);
        let scale_field = if let Some(source_reason) = &source_reason {
            invalid(at, Some(source_reason))?
        } else {
            // Keyed by window, not capture session: routine captures share it.
            let mut status = self.hud_scale.update(&source_image, Some((sample.layout().to_string(), source_size, geometry.clone())));
            scale = status["scale"].as_f64();
            // Native only within NATIVE_BAND: live 2026-11-22, a HUD set to 1.0099 counted as native
            // under the 2% change band, and the fixed boxes, 3 px off, read no hull or speed.
            // A HUD found too small or too large keeps its reason for the panel (hud_scale.OUTSIDE).
            let outside = matches!(status["reason"].as_str(), Some("hud_too_small" | "hud_too_large"));
            if self.layout.control_supported() && !outside && scale.is_none_or(|s| (s - 1.).abs() <= NATIVE_BAND) {
                scale = None;
                // Unmeasured, the reason stays: the panel names it when the hull does not read either.
                status.insert("scale".into(), crate::pyjson::float(1.));
                status.insert("status".into(), json!("native"));
            }
            if let Some(scale) = scale {
                scaled = Some(self.scaled.read(&source_image, scale));
            }
            valid(Value::Object(status), at)?
        };
        // Even before confirmation, this frame's detected factor beats guessing.
        let detected = if scale_field.valid { scale.or_else(|| scale_field.value["frame_scale"].as_f64()) } else { None };
        let measured: Option<Vec<f64>> = detected.filter(|&d| d != 0.).map(|d| vec![d]);
        let ship_field = if let Some(source_reason) = &source_reason {
            self.game_state.reset(source_reason);
            invalid(at, Some(source_reason))?
        } else if let Some(raw) = &scaled {
            valid(Value::Object(scaled_ship(raw)), at)?
        } else {
            valid(Value::Object(self.game_state.read(&source_image, Some(context.clone()), Some(sequence), Some(at),
                                                     measured.as_deref())), at)?
        };
        let mining_enabled = (self.mining_enabled_provider)();
        if !mining_enabled && reason.is_none() {
            reason = Some("mining_feature_disabled".into());
        }
        let mut fields: Option<IndexMap<String, FieldValue>> = None;
        let mut evidence = Map::new();
        let mut image: Option<RgbImage> = Some(source_image.clone());
        let attempt = (|| -> Result<(), String> {
            if let Some(reason) = &reason {
                self.calibrator.reset(reason);
            } else if let Some(raw) = &scaled {
                fields = Some(scaled_fields(raw, at)?);
                evidence.insert("reasons".into(), json!([]));
                image = None;
            } else if !self.layout.control_supported() {
                image = self.calibrator.update(&source_image, Some(context.clone()), sequence, at, measured.as_deref());
                if image.is_none() {
                    reason = Some(self.calibrator.reason.clone());
                }
            }
            if reason.is_none() && fields.is_none() {
                let normalized = Normalized { layout: sample.layout().to_string(), acquired_at: at,
                                              image: image.clone().expect("the frame to read") };
                let result = self.mining_reader()?.recognize(&normalized)?;
                let mut read = result.fields;
                evidence = read["ocr_evidence"].value.as_object().cloned().unwrap_or_default();
                reason = result.reason;
                if self.layout.control_supported() {
                    native_card_fallback(&mut read, &self.scaled, &source_image, at)?;
                }
                fields = Some(read);
            }
            Ok(())
        })();
        if let Err(error) = attempt {
            let failed = format!("mining_recognition_failed: {error}");
            self.calibrator.reset(&failed);
            reason = Some(failed);
            fields = None;
        }
        let mut fields = match fields {
            Some(fields) => fields,
            None => {
                // Missing target anchors are field-level recognition failures;
                // they do not make the independently captured game image unhealthy.
                evidence = Map::new();
                evidence.insert("reasons".into(), json!([reason]));
                HUD_FIELDS.iter().chain(&MINING_FIELDS).map(|name| Ok((name.to_string(), invalid(at, reason.as_deref())?)))
                    .collect::<Result<_, String>>()?
            }
        };
        let healthy = source_reason.is_none();
        let ship_value = ship_field.value.as_object().cloned();
        fields.insert("ship_telemetry".into(), ship_field);
        // Fixed boxes only fit the native client and HUD; scaled HUDs register their own.
        let hud_layout = if source_reason.is_some() || scaled.is_some() || !self.layout.control_supported() {
            self.hud_layout.reset();
            let why = source_reason.as_deref().unwrap_or(if scaled.is_some() { "measured_hud_scale" } else { "native_client_size_required" });
            invalid(at, Some(why))?
        } else {
            valid(Value::Object(self.hud_layout.update(&source_image, ship_value.as_ref(), Some(context.clone()), Some(sequence))), at)?
        };
        fields.insert("hud_layout".into(), hud_layout);
        let scale_value = scale_field.value.clone();
        let scale_reason = scale_field.value["reason"].as_str().filter(|r| !r.is_empty()).map(str::to_string);
        fields.insert("hud_scale".into(), scale_field);
        let selected = match &source_reason {
            Some(why) => invalid(at, Some(why))?,
            None => valid(Value::Object(self.selected_target.read(&source_image, scale)), at)?,
        };
        fields.insert("selected_target".into(), selected);
        // Squadmates' target buttons: the click points Auto-fight selects targets with.
        let squad = if let Some(why) = &source_reason {
            invalid(at, Some(why))?
        } else if self.layout.control_supported() && scale.is_none() {
            valid(Value::Object(read_squad_targets(&source_image, None)), at)?
        } else if scale.is_none() {
            invalid(at, Some(scale_reason.as_deref().unwrap_or("hud_scale_unverified")))?
        } else {
            valid(Value::Object(read_squad_targets(&source_image, scale)), at)?
        };
        fields.insert("squad_targets".into(), squad);
        fields.insert("features".into(), valid(json!({"mining": {"enabled": mining_enabled, "reason": reason}}), at)?);
        evidence.insert("source_frame_size".into(), json!([source_size.0, source_size.1]));
        let recognition = if image.is_some() && reason.is_none() { CALIBRATED_SIZE } else { source_size };
        evidence.insert("recognition_frame_size".into(), json!([recognition.0, recognition.1]));
        evidence.insert("startup_layout".into(), Value::Object(self.layout.metadata()));
        let calibration = if let Some(scale) = scale {
            json!({"status": "registered", "method": "measured_hud_scale", "scale": scale, "routines": SCALED_ROUTINES})
        } else if self.layout.control_supported() {
            json!({"status": "existing_profile", "validation": "native_profile_size"})
        } else {
            let mut metadata = self.calibrator.metadata();
            metadata.insert("measured_hud_scale".into(), scale_value);
            Value::Object(metadata)
        };
        evidence.insert("startup_calibration".into(), calibration);
        evidence.insert("resampling".into(), json!(if scaled.is_some() { "scaled_hud_readers" }
            else if !self.layout.control_supported() && reason.is_none() { "registered_hud_regions" } else { "none" }));
        evidence.insert("resampling_validation".into(), json!(if scaled.is_some() { "measured_hud_scale" }
            else if self.layout.control_supported() { "native_profile_size" } else { "experimental_unvalidated" }));
        fields.insert("ocr_evidence".into(), valid(Value::Object(evidence), at)?);
        Ok(RecognitionResult { frame_size: source_size, fields, healthy, reason })
    }
}

pub const CARD_FALLBACK: [&str; 4] = ["distance", "target_identity", "target_max_hp", "target_current_hp"];

/// A selected asteroid's range and HP from the scaled readers at factor 1, where the native
/// reader's fixed pixel layouts give none. Live 2026-11-27 in Hatir, most clicked rocks dropped:
/// a part-mined rock's HP ("1858/3446", the red fill ending under the digits) failed the native
/// separator check, and a planetoid behind the card hid its range; the range under the rock's
/// bracket and the scaled card text read both.
pub fn native_card_fallback(fields: &mut IndexMap<String, FieldValue>, scaled: &ScaledHudReader, image: &RgbImage,
                            observed_at: f64) -> Result<(), String> {
    if fields.get("asteroid_selected").is_none_or(|f| f.value != Value::Bool(true))
        || CARD_FALLBACK.iter().filter_map(|name| fields.get(*name)).all(|f| f.valid) {
        return Ok(());
    }
    let raw = scaled.target(image, 1.);
    if raw["asteroid_selected"] != true && !(fields["target_identity"].valid && !raw["distance"].is_null()) {
        return Ok(()); // no ASTEROID title read: only a range under the selected bracket is taken
    }
    for name in CARD_FALLBACK {
        if let Some(field) = fields.get(name) && !field.valid && raw.get(name).is_some_and(|v| !v.is_null()) {
            fields.insert(name.into(), valid(raw[name].clone(), observed_at)?);
        }
    }
    Ok(())
}

/// Routine fields from ScaledHudReader output, with the native reader's meanings.
pub fn scaled_fields(raw: &Map<String, Value>, observed_at: f64) -> Result<IndexMap<String, FieldValue>, String> {
    let mut fields = IndexMap::new();
    for name in HUD_FIELDS {
        let value = raw.get(name).cloned().unwrap_or(Value::Null);
        let field = if !value.is_null() {
            valid(value, observed_at)?
        } else if name.starts_with("target_") && raw["asteroid_selected"] != true {
            invalid(observed_at, Some("asteroid_title_not_verified"))?
        } else {
            invalid(observed_at, Some("unreadable_or_absent"))?
        };
        fields.insert(name.to_string(), field);
    }
    for name in MINING_FIELDS {
        fields.insert(name.to_string(), invalid(observed_at, Some(&format!("mining_recognizer_not_validated:{name}")))?);
    }
    Ok(fields)
}

/// Display-only ship instruments from the scaled readers.
pub fn scaled_ship(raw: &Map<String, Value>) -> Map<String, Value> {
    let get = |key: &str| raw.get(key).cloned().unwrap_or(Value::Null);
    let reasons: Map<String, Value> = [("hull", "hull_current"), ("energy", "energy_current"), ("speed", "speed")].iter()
        .filter(|(_, key)| get(key).is_null()).map(|(name, _)| (name.to_string(), json!("unreadable"))).collect();
    let mut out = Map::new();
    out.insert("profile".into(), json!("scaled-ship-telemetry"));
    out.insert("display_only".into(), json!(true));
    for key in ["speed", "hull_current", "hull_max", "energy_current", "energy_max"] {
        out.insert(key.into(), get(key));
    }
    out.insert("reasons".into(), Value::Object(reasons));
    out.insert("calibration".into(), json!({"status": "measured_hud_scale", "scale": get("hud_scale")}));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_native_size_controls_and_other_sizes_run_the_scaled_routines() {
        let scaled = StartupLayout::new((3840, 2160)).unwrap();
        assert!(!scaled.control_supported());
        for name in ["npc_fight", "scan_selected", "auto_scan_selected", "scan_nearby_unscanned"] {
            assert!(scaled.routine_supported(name), "{name}");
        }
        assert!(!scaled.routine_supported("approach_current_target"));
        assert!(scaled.input_supported());
        let native = StartupLayout::new((2560, 1440)).unwrap();
        assert!(native.control_supported() && native.routine_supported("approach_current_target"));
        assert_eq!(StartupLayout::new((0, 1440)), Err("invalid_game_client_dimensions".into()));
    }

    #[test]
    fn metadata_is_pythons_dict() {
        let text = crate::pyjson::dumps(&Value::Object(StartupLayout::new((1920, 1200)).unwrap().metadata()), crate::pyjson::DEFAULT).unwrap();
        assert_eq!(text, "{\"discovery\": \"physical_client_rectangle\", \"client_size\": [1920, 1200], \"calibrated_size\": [2560, 1440], \
\"profile\": \"largehud-20261003\", \"mode\": \"auto_calibration\", \"registration_required\": true, \"control_supported\": false, \
\"control_reason\": \"game_client_dimensions_not_control_validated\", \"scaled_routines\": [\"npc_fight\", \"scan_selected\", \
\"auto_scan_selected\", \"scan_nearby_unscanned\", \"scan_field\", \"auto_mine\", \"spectris_farm\", \"ship_change\", \"travel\", \
\"fly_to\", \"ui_probe\", \"gear_change\"]}");
        let native = StartupLayout::new((2560, 1440)).unwrap().metadata();
        assert_eq!(native["control_reason"], Value::Null);
        assert_eq!(native["scaled_routines"], json!([]));
    }

    #[test]
    fn another_profile_is_refused() {
        assert_eq!(StartupHudRecognizer::new((2560, 1440), "restart-20261001", Box::new(|| true), None).err().as_deref(),
                   Some("startup_requires_explicit_large_hud_profile"));
    }
}
