//! HudRecognizer and MiningHudRecognizer results recorded by dashboard/parity/recognition.py
//! (test_recognition, test_mining_recognition, and every PNG fixture frame under each profile,
//! 4K frames also through the BOX resampling) match Python's field by field.

mod common;

use bsgo::mining_recognition::MiningHudRecognizer;
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::recognition::{HudRecognizer, RecognitionResult, Sample};
use bsgo::replay::FrameSample;
use common::{Images, report, without_time};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn plain(result: &RecognitionResult) -> Value {
    let fields: Map<String, Value> = result.fields.iter().map(|(name, f)| (name.clone(), json!({
        "value": without_time(f.value.clone()), "observed_at": f.observed_at, "valid": f.valid, "reason": f.reason}))).collect();
    json!({"frame_size": [result.frame_size.0, result.frame_size.1], "fields": fields, "healthy": result.healthy, "reason": result.reason})
}

/// Python's results with their time fields dropped and observed_at compared as numbers.
fn expected(result: &Value) -> Value {
    let mut result = result.clone();
    for field in result["fields"].as_object_mut().unwrap().values_mut() {
        field["observed_at"] = json!(field["observed_at"].as_f64().unwrap());
    }
    result
}

#[test]
fn recognizer_results_match_python() {
    let data = bsgo::fixtures::golden("recognition.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let mut huds: HashMap<(String, Option<(u32, u32)>), HudRecognizer> = HashMap::new();
    let mut minings: HashMap<(String, Option<(u32, u32)>), MiningHudRecognizer> = HashMap::new();
    let calls = data["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let args = &call["args"];
        let profile = args["profile"].as_str().unwrap().to_string();
        let size = args["source_frame_size"].as_array().map(|s| (s[0].as_u64().unwrap() as u32, s[1].as_u64().unwrap() as u32));
        let (layout, at) = (args["layout"].as_str().unwrap(), args["acquired_at"].as_f64().unwrap());
        let row = (!call["image"].is_null()).then(|| &images.images[call["image"].as_str().unwrap()]);
        let sample: Box<dyn Sample> = match row {
            Some(row) if row.get("patch").is_none() && row.get("frame").is_some() => Box::new(FrameSample {
                path: bsgo::fixtures::repo_root().join(row["frame"].as_str().unwrap()), acquisition_sequence: index as u64,
                session_epoch: 1, layout: layout.into(), acquired_at: at, source_id: String::new(), window_id: String::new() }),
            _ => {
                let image = match row {
                    Some(_) => (*images.get(&call["image"])).clone(),
                    None => image::RgbImage::new(4, 3),
                };
                let geometry = WindowGeometry { hwnd: 1, pid: 1, title: "BSGO".into(), client_size: (image.width() as i32, image.height() as i32),
                                                screen_origin: (0, 0) };
                Box::new(NativeFrame::new(index as u64, 1, layout, at, image.width(), image.height(), image.into_raw(), geometry).unwrap())
            }
        };
        let result = if call["kind"] == "hud" {
            huds.entry((profile.clone(), size)).or_insert_with(|| HudRecognizer::new(&profile, size).unwrap()).recognize(sample.as_ref())
        } else {
            minings.entry((profile.clone(), size)).or_insert_with(|| MiningHudRecognizer::new(&profile, size).unwrap()).recognize(sample.as_ref())
        };
        let got = plain(&result.unwrap());
        if got != expected(&call["result"]) {
            failures.push(format!("#{index} {} {:?} {}:\n  python {}\n  rust   {}", call["kind"], profile, row.map_or(&Value::Null, |r| &r["frame"]),
                                  call["result"], got));
        }
    }
    report(&failures, calls.len());
}

#[test]
fn recognizer_rejects_unsupported_sizes_and_large_hud_resampling() {
    assert_eq!(HudRecognizer::new("original", Some((1920, 1080))).err().as_deref(), Some("unsupported_source_frame_size"));
    assert_eq!(HudRecognizer::new("largehud-20261003", Some((3840, 2160))).err().as_deref(), Some("large_hud_requires_native_pixels"));
}

#[test]
fn mining_capabilities_match_python() {
    let mining = MiningHudRecognizer::new("original", None).unwrap();
    for (name, capable) in &mining.capabilities {
        assert_eq!(*capable, ["distance", "speed", "asteroid_selected", "target_identity", "target_portrait"].contains(&name.as_str()), "{name}");
    }
    for name in ["scan_result", "mining_active", "inventory", "inventory_conflict", "owned", "selection_revision"] {
        assert_eq!(mining.capabilities.get(name), Some(&false), "{name}");
    }
    assert!(MiningHudRecognizer::new("largehud-20261003", None).unwrap().capabilities.values().all(|c| !c));
}
