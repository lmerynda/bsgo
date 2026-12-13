//! Every HudReader / LargeHudReader call recorded by dashboard/parity/hud_reader.py (the
//! hud-reader tests, test_large_hud, test_recognition and every fixture frame under every
//! profile) gives Python's result.

mod common;

use bsgo::hud_reader::HudReader;
use bsgo::large_hud_reader::{LargeHudReader, SpeedOptions};
use bsgo::ship_telemetry::ShipTelemetryReader;
use common::{frame_of, read3};
use serde_json::{Value, json};
use std::collections::HashMap;

fn replay(golden: &str) {
    let data = bsgo::fixtures::golden(golden);
    let crops = data["crops"].as_object().unwrap();
    let mut readers: HashMap<(String, String), HudReader> = HashMap::new();
    let large = LargeHudReader::new();
    let ship = ShipTelemetryReader::new(std::sync::Arc::new(LargeHudReader::new()));
    let mut failures = Vec::new();
    let calls = data["calls"].as_array().unwrap();
    for (index, call) in calls.iter().enumerate() {
        let image = frame_of(call, crops);
        let method = call["method"].as_str().unwrap();
        let got: Value = if call["kind"] == "hud" {
            let key = (call["profile"].as_str().unwrap().to_string(), call["speed_raster"].as_str().unwrap().to_string());
            let reader = readers.entry(key.clone()).or_insert_with(|| HudReader::new(&key.0, &key.1).unwrap());
            if let Some(boxes) = call.get("boxes") {
                let b = |i: usize| { let v = &boxes[i]; (v[0].as_i64().unwrap(), v[1].as_i64().unwrap(), v[2].as_i64().unwrap(), v[3].as_i64().unwrap()) };
                (reader.distance_box, reader.speed_box, reader.title_box) = (b(0), b(1), b(2));
            }
            match method {
                "read" => {
                    let captured = call.get("captured_age").and_then(Value::as_f64).map(|age| bsgo::hud_reader::wall_time() - age);
                    common::without_time(Value::Object(reader.read(&image, captured)))
                }
                "distance" => read3(reader.distance(&image)),
                "speed" => read3(reader.speed(&image)),
                "maximum_hp" => read3(reader.maximum_hp(&image)),
                other => panic!("{other}"),
            }
        } else {
            match method {
                "read" => common::without_time(Value::Object(large.read(&image, None))),
                "distance" => read3(large.distance(&image)),
                "maximum_hp" => read3(large.maximum_hp(&image)),
                "current_hp" => read3(large.current_hp(&image, call["maximum_hp"].as_i64())),
                "hull" => {
                    let (a, b, reason, c, d) = large.hull(&image);
                    json!([a, b, reason, c, d])
                }
                "speed" => {
                    let o = &call["options"];
                    let mut options = SpeedOptions {
                        minimum_brightness: o["minimum_brightness"].as_u64().unwrap() as u8,
                        raster_error: o["raster_error"].as_f64().unwrap(),
                        ..SpeedOptions::default()
                    };
                    if o["ship_variants"] == true {
                        options.one_variants = ship.one_variants.clone();
                        options.digit_variants = ship.digit_variants.clone();
                    }
                    read3(large.speed(&image, &options))
                }
                other => panic!("{other}"),
            }
        };
        if got != call["result"] {
            failures.push(format!("#{index} {} {} {}:\n  python {}\n  rust   {}", call["kind"], method,
                call.get("frame").unwrap_or(&Value::Null), call["result"], got));
        }
    }
    assert!(failures.is_empty(), "{} of {} calls differ:\n{}", failures.len(), calls.len(),
        failures.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn hud_reader_calls_match_python() {
    replay("hud_reader.json");
}

#[test]
fn large_hud_reader_calls_match_python() {
    replay("large_hud_reader.json");
}
