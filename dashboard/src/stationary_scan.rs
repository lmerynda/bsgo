//! Independent native evidence for stationary scanner input only (`stationary_scan.py`).
//!
//! The measured multi-threshold ship-font reader is restricted here to an exact
//! zero speed and full hull. It does not replace navigation fields or authorize
//! movement, targeting, weapons, or a stop claim after navigation.

use crate::ship_telemetry::ShipTelemetryReader;
use crate::large_hud_reader::LargeHudReader;
use crate::state::Snapshot;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Python `==` between JSON values: numbers compare by value (`0 == 0.0`).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(x), Some(y)) => x == y,
            _ => x.as_f64() == y.as_f64(),
        },
        _ => a == b,
    }
}

/// `type(v) is int` (bools are separate JSON values).
fn is_int(value: Option<&Value>) -> bool {
    value.is_some_and(|v| v.is_i64() || v.is_u64())
}

pub struct StationaryScanReader {
    pub reader: ShipTelemetryReader,
}

impl StationaryScanReader {
    pub fn new(large_reader: Arc<LargeHudReader>) -> Self {
        StationaryScanReader { reader: ShipTelemetryReader::new(large_reader) }
    }

    pub fn read(&self, image: &RgbImage, selected_asteroid: bool) -> Map<String, Value> {
        let values = self.reader.read(image);
        let speed = values["speed"].clone();
        let stopped = speed.as_f64() == Some(0.0);
        let (hull, maximum) = (values["hull_current"].as_i64(), values["hull_max"].as_i64());
        let full = matches!((hull, maximum), (Some(h), Some(m)) if h > 0 && h == m);
        let mut result = Map::new();
        result.insert("profile".into(), json!("native-stationary-scanner-v1"));
        result.insert("input_scope".into(), json!("scanner_only"));
        result.insert("frame_size".into(), json!([image.width(), image.height()]));
        result.insert("stationary_verified".into(), json!(stopped));
        result.insert("full_hull_verified".into(), json!(full));
        result.insert("speed".into(), speed);
        result.insert("hull_current".into(), json!(hull));
        result.insert("hull_max".into(), json!(maximum));
        result.insert("reason".into(), json!(if stopped && full { "stationary_scanner_ready" }
            else if !stopped { "stationary_speed_not_verified" } else { "full_hull_not_verified" }));
        if selected_asteroid && image.dimensions() == (2560, 1440) {
            let (current, maximum_hp, reason) = self.reader.ratio(image, self.reader.reader.box_named("hp_box"),
                &[100, 120, 135, 140, 145, 150, 160]);
            if reason.is_none() {
                result.insert("target_current_hp".into(), json!(current));
                result.insert("target_max_hp".into(), json!(maximum_hp));
                result.insert("target_identity".into(), json!(format!("asteroid:hp:{}", maximum_hp.unwrap())));
                result.insert("target_ratio_verified".into(), json!(true));
            }
        }
        result
    }
}

fn evidence<'a>(snapshot: Option<&'a Snapshot>, now: f64) -> Option<&'a Map<String, Value>> {
    let snapshot = snapshot?;
    let field = snapshot.fields.get("stationary_scan_evidence")?;
    if !snapshot.healthy || snapshot.frame_size != (2560, 1440) || !(0.0..2.0).contains(&(now - snapshot.acquired_at))
        || !field.valid || field.observed_at != snapshot.acquired_at {
        return None;
    }
    let row = field.value.as_object()?;
    let frame_size: Vec<u64> = row.get("frame_size").and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    if row.get("profile") != Some(&json!("native-stationary-scanner-v1")) || row.get("input_scope") != Some(&json!("scanner_only"))
        || frame_size != [snapshot.frame_size.0 as u64, snapshot.frame_size.1 as u64] {
        return None;
    }
    Some(row)
}

/// Passive ratio evidence can retain selection during human flight.
///
/// It supplies no speed, hull, range or input permission. Scanner admission
/// separately requires stationary_scan_values and every target/frame guard.
pub fn scanner_target_values(snapshot: Option<&Snapshot>, now: f64) -> Option<Map<String, Value>> {
    let row = evidence(snapshot, now)?;
    let snapshot = snapshot?;
    if row.get("target_ratio_verified") != Some(&json!(true)) {
        return None;
    }
    let selected = snapshot.fields.get("asteroid_selected")?;
    let (maximum, current) = (row.get("target_max_hp"), row.get("target_current_hp"));
    if !selected.valid || selected.observed_at != snapshot.acquired_at || selected.value != json!(true)
        || !is_int(maximum) || maximum?.as_i64()? <= 0
        || !is_int(current) || !(0..=maximum?.as_i64()?).contains(&current?.as_i64()?)
        || row.get("target_identity") != Some(&json!(format!("asteroid:hp:{}", maximum?.as_i64()?))) {
        return None;
    }
    let mut values = Map::new();
    values.insert("target_max_hp".into(), maximum?.clone());
    values.insert("target_identity".into(), row["target_identity"].clone());
    for (name, value) in &values {
        if let Some(calibrated) = snapshot.fields.get(name)
            && calibrated.valid && (calibrated.observed_at != snapshot.acquired_at || !py_eq(&calibrated.value, value)) {
            return None;
        }
    }
    Some(values)
}

pub fn stationary_scan_values(snapshot: Option<&Snapshot>, now: f64) -> Option<Map<String, Value>> {
    let row = evidence(snapshot, now)?;
    let snapshot = snapshot?;
    let speed = row.get("speed");
    if row.get("stationary_verified") != Some(&json!(true)) || row.get("full_hull_verified") != Some(&json!(true))
        || !speed.is_some_and(Value::is_number) || speed?.as_f64() != Some(0.0)
        || !is_int(row.get("hull_current")) || row["hull_current"].as_i64()? <= 0
        || !is_int(row.get("hull_max"))
        || !py_eq(&row["hull_current"], &row["hull_max"]) {
        return None;
    }
    let mut values = Map::new();
    values.insert("speed".into(), row["speed"].clone());
    values.insert("hull_current".into(), row["hull_current"].clone());
    values.insert("hull_max".into(), row["hull_max"].clone());
    if row.get("target_ratio_verified") == Some(&json!(true)) {
        values.extend(scanner_target_values(Some(snapshot), now)?);
    }
    for name in values.keys() {
        if let Some(calibrated) = snapshot.fields.get(name)
            && calibrated.valid
            && (calibrated.observed_at != snapshot.acquired_at || !py_eq(&calibrated.value, row.get(name).unwrap_or(&Value::Null))) {
            return None;
        }
    }
    Some(values)
}
