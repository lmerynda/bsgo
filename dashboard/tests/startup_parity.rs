//! StartupHudRecognizer and SelectedTargetReader calls recorded by dashboard/parity/startup.py
//! (test_selected_target, test_hud_layout, test_hud_scale, test_squad_targets, and every fixture
//! frame at least 1000 wide read in order by one recognizer per size) give Python's results, each
//! recognizer and HUD scale tracker replayed in the order Python used them.

mod common;

use bsgo::hud_reader::Box4;
use bsgo::hud_scale::HudScaleTracker;
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::recognition::load_hud_reader;
use bsgo::selected_scan_vision::{self as marker, PHASE, Phase};
use bsgo::selected_target::SelectedTargetReader;
use bsgo::ship_telemetry::ShipTelemetryReader;
use bsgo::startup_layout::{PROFILE, ScaleContext, StartupHudRecognizer};
use common::{Images, report};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn box4(value: &Value) -> Box4 {
    let v: Vec<i64> = value.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
    (v[0], v[1], v[2], v[3])
}

/// recorder.plain leaves out wall-clock fields.
fn without_time(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.into_iter()
            .filter(|(k, _)| !matches!(k.as_str(), "utc" | "recognition_ms" | "frame_age_ms" | "captured_at" | "stage_age_real_seconds"))
            .map(|(k, v)| (k, without_time(v))).collect()),
        Value::Array(items) => Value::Array(items.into_iter().map(without_time).collect()),
        other => other,
    }
}

fn pair(value: &Value) -> (i32, i32) {
    (value[0].as_i64().unwrap() as i32, value[1].as_i64().unwrap() as i32)
}

/// The first differing path, for the report.
fn first_difference(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            if x.keys().collect::<Vec<_>>() != y.keys().collect::<Vec<_>>() {
                return Some(format!("{path}: keys {:?} vs {:?}", x.keys().collect::<Vec<_>>(), y.keys().collect::<Vec<_>>()));
            }
            x.iter().find_map(|(k, v)| first_difference(&format!("{path}.{k}"), v, &y[k]))
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(i, (v, w))| first_difference(&format!("{path}[{i}]"), v, w))
        }
        _ => (a != b).then(|| format!("{path}: python {a} rust {b}")),
    }
}

struct Instance {
    recognizer: StartupHudRecognizer,
    mining: Arc<AtomicBool>,
}

#[test]
fn startup_calls_match_python() {
    let data = bsgo::fixtures::golden("startup.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let mut trackers: HashMap<i64, Arc<HudScaleTracker<ScaleContext>>> = HashMap::new();
    let mut instances: HashMap<i64, Instance> = HashMap::new();
    let large = load_hud_reader(PROFILE, None).unwrap().large().cloned().unwrap();
    let cards = SelectedTargetReader::new(&ShipTelemetryReader::new(large));
    marker::reset_phase();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let (kind, method) = (call["kind"].as_str().unwrap(), call["method"].as_str().unwrap());
        let k = &call["kwargs"];
        let got = match (kind, method) {
            ("phase", _) => {
                *PHASE.lock().unwrap() = Phase { last: k["last"].as_f64().unwrap(),
                    size: k["size"].as_array().map(|s| (s[0].as_u64().unwrap() as u32, s[1].as_u64().unwrap() as u32)),
                    box_: (!k["box"].is_null()).then(|| box4(&k["box"])), missed: k["missed"].as_u64().unwrap() as usize };
                continue;
            }
            ("startup", "new") => {
                let size = &call["args"][0];
                let tracker = trackers.entry(k["tracker"].as_i64().unwrap()).or_default().clone();
                let mining = Arc::new(AtomicBool::new(true));
                let flag = mining.clone();
                let recognizer = StartupHudRecognizer::new((size[0].as_u64().unwrap() as u32, size[1].as_u64().unwrap() as u32), PROFILE,
                    Box::new(move || flag.load(Ordering::SeqCst)), Some(tracker)).unwrap();
                instances.insert(call["instance"].as_i64().unwrap(), Instance { recognizer, mining });
                continue;
            }
            ("startup", "call") => {
                let image = images.get(&call["image"]);
                let instance = instances.get_mut(&call["instance"].as_i64().unwrap()).unwrap();
                instance.mining.store(k["mining_enabled"] == true, Ordering::SeqCst);
                let g = &k["geometry"];
                let geometry = WindowGeometry::new(g["hwnd"].as_i64().unwrap() as isize, g["pid"].as_u64().unwrap() as u32,
                    g["title"].as_str().unwrap(), pair(&g["client_size"]), pair(&g["screen_origin"]));
                let mut frame = NativeFrame::new(k["acquisition_sequence"].as_u64().unwrap(), k["session_epoch"].as_u64().unwrap(),
                    k["layout"].as_str().unwrap(), k["acquired_at"].as_f64().unwrap(), image.width(), image.height(),
                    image.as_raw().clone(), geometry).unwrap();
                frame.source_id = k["source_id"].as_str().unwrap().into();
                let result = instance.recognizer.recognize(&frame).unwrap();
                let fields: Map<String, Value> = result.fields.iter().map(|(name, f)| (name.clone(), f.plain())).collect();
                json!({"frame_size": [result.frame_size.0, result.frame_size.1], "fields": fields,
                       "healthy": result.healthy, "reason": result.reason})
            }
            ("selected_target", "read") => {
                let image = images.get(&call["image"]);
                let scale = call["args"].as_array().unwrap().first().or_else(|| k.get("scale")).and_then(Value::as_f64);
                Value::Object(cards.read(&image, scale))
            }
            other => panic!("{other:?}"),
        };
        let got = without_time(got);
        if got != call["result"] {
            failures.push(format!("#{index} {kind}.{method}: {}", first_difference("", &call["result"], &got).unwrap_or_default()));
        }
    }
    report(&failures, calls.len());
}
