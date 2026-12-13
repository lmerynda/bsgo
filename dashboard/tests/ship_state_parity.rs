//! ship_telemetry, stationary_scan, hud_layout, hud_calibration and game_state calls recorded by
//! dashboard/parity/ship_state.py (test_ship_telemetry, test_stationary_scan, test_hud_layout,
//! test_game_state, and every fixture frame) give Python's results, stateful readers in order.

mod common;

use bsgo::game_state::GameStateReader;
use bsgo::hud_calibration::HudAnchorCalibrator;
use bsgo::hud_layout::{HudLayoutMonitor, frame_verdict};
use bsgo::large_hud_reader::LargeHudReader;
use bsgo::ship_telemetry::ShipTelemetryReader;
use bsgo::stationary_scan::StationaryScanReader;
use common::{Images, report, without_time};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

fn context(args: &Value) -> Option<String> {
    args["context"].as_str().map(str::to_string)
}

fn scales(args: &Value) -> Option<Vec<f64>> {
    args["scales"].as_array().map(|s| s.iter().map(|v| v.as_f64().unwrap()).collect())
}

#[test]
fn ship_state_calls_match_python() {
    let data = bsgo::fixtures::golden("ship_state.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let large = Arc::new(LargeHudReader::new());
    let ship = ShipTelemetryReader::new(large.clone());
    let station = StationaryScanReader::new(large.clone());
    let mut monitors: HashMap<i64, HudLayoutMonitor<String>> = HashMap::new();
    let mut states: HashMap<i64, GameStateReader<String>> = HashMap::new();
    let mut calibrators: HashMap<i64, HudAnchorCalibrator<String>> = HashMap::new();
    let calls = data["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let args = &call["args"];
        let instance = call["instance"].as_i64().unwrap();
        if call["method"] == "reset" {
            match call["kind"].as_str().unwrap() {
                "game_state" => states.get_mut(&instance).expect("reset of a used reader").reset(args["reason"].as_str().unwrap()),
                _ => monitors.get_mut(&instance).expect("reset of a used monitor").reset(),
            }
            continue;
        }
        let image = images.get(&call["image"]);
        let got = match (call["kind"].as_str().unwrap(), call["method"].as_str().unwrap()) {
            ("ship", "read") => Value::Object(ship.read(&image)),
            ("ship", "read_display_bars") => ship.read_display_bars(&image).map_or(Value::Null, Value::Object),
            ("stationary", "read") => Value::Object(station.read(&image, args["selected_asteroid"] == true)),
            ("verdict", _) => {
                let b = &args["hull_box"];
                let (verdict, evidence) = frame_verdict(&image, (b[0].as_i64().unwrap(), b[1].as_i64().unwrap(),
                    b[2].as_i64().unwrap(), b[3].as_i64().unwrap()), args["telemetry"].as_object());
                json!([verdict, evidence])
            }
            ("layout", _) => {
                let monitor = monitors.entry(instance).or_insert_with(|| HudLayoutMonitor::new(large.box_named("hull_box"), 3));
                Value::Object(monitor.update(&image, args["telemetry"].as_object(), context(args), args["sequence"].as_i64()))
            }
            ("game_state", _) => {
                let reader = states.entry(instance).or_insert_with(|| GameStateReader::new(large.clone()));
                Value::Object(reader.read(&image, context(args), args["sequence"].as_i64(), args["observed_at"].as_f64(),
                                          scales(args).as_deref()))
            }
            ("calibrator", _) => {
                let calibrator = calibrators.entry(instance).or_insert_with(|| HudAnchorCalibrator::new(large.clone()));
                let canvas = calibrator.update(&image, context(args), args["sequence"].as_i64().unwrap(),
                                               args["observed_at"].as_f64().unwrap(), scales(args).as_deref());
                let digest = canvas.map(|c| format!("{:x}", Sha256::digest(c.as_raw()))[..16].to_string());
                json!({"canvas": digest, "metadata": calibrator.metadata()})
            }
            other => panic!("{other:?}"),
        };
        let got = without_time(got);
        if got != call["result"] {
            failures.push(format!("#{index} {} {} {}:\n  python {}\n  rust   {}", call["kind"], call["method"],
                images.images[call["image"].as_str().unwrap()].get("frame").unwrap_or(&Value::Null), call["result"], got));
        }
    }
    report(&failures, calls.len());
}
