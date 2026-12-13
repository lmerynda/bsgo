//! hud_scale and selected_scan_vision calls recorded by dashboard/parity/scale_marker.py
//! (test_hud_scale, test_selected_scan_vision, and every fixture frame) give Python's results,
//! the tracker and read_selected_marker's phase state replayed in order.

mod common;

use bsgo::hud_reader::Box4;
use bsgo::hud_scale::{self, FONT, HudScaleTracker, ScaledCardReader, ScaledHudReader};
use bsgo::selected_scan_vision::{self as marker, PHASE, Phase};
use common::{Images, report};
use serde_json::{Value, json};
use std::collections::HashMap;

fn box4(value: &Value) -> Box4 {
    let v: Vec<i64> = value.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
    (v[0], v[1], v[2], v[3])
}

fn box_value(b: Option<Box4>) -> Value {
    b.map_or(Value::Null, |b| json!([b.0, b.1, b.2, b.3]))
}

/// The call's argument `name`: positional `index` after the image, else the keyword, else `default`.
fn arg<'a>(call: &'a Value, index: usize, name: &str, default: &'a Value) -> &'a Value {
    call["args"].as_array().unwrap().get(index).or_else(|| call["kwargs"].get(name)).unwrap_or(default)
}

fn float(value: Option<f64>) -> Value {
    value.map_or(Value::Null, bsgo::pyjson::float)
}

#[test]
fn scale_and_marker_calls_match_python() {
    let data = bsgo::fixtures::golden("scale_marker.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let mut trackers: HashMap<i64, HudScaleTracker<Value>> = HashMap::new();
    let (card, scaled) = (ScaledCardReader::default(), ScaledHudReader::default());
    let (null, falsy) = (Value::Null, Value::Bool(false));
    marker::reset_phase();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let method = call["method"].as_str().unwrap();
        if call["kind"] == "phase" {
            let k = &call["kwargs"];
            *PHASE.lock().unwrap() = Phase { last: k["last"].as_f64().unwrap(),
                size: k["size"].as_array().map(|s| (s[0].as_u64().unwrap() as u32, s[1].as_u64().unwrap() as u32)),
                box_: (!k["box"].is_null()).then(|| box4(&k["box"])), missed: k["missed"].as_u64().unwrap() as usize };
            continue;
        }
        let image = images.get(&call["image"]);
        let scale = |i: usize| arg(call, i, "scale", &null).as_f64().unwrap();
        let got = match (call["kind"].as_str().unwrap(), method) {
            (_, "detect_scale") => {
                let (s, evidence) = hud_scale::detect_scale(&image);
                json!([float(s), evidence])
            }
            (_, "read_speed") => float(hud_scale::read_speed(&image, scale(0))),
            (_, "bar_fill") => float(hud_scale::bar_fill(&image, box4(arg(call, 0, "box", &null)))),
            (_, "inside_bar") => box_value(Some(hud_scale::inside_bar(&image, box4(arg(call, 0, "box", &null))))),
            ("font", "text") => json!(FONT.text(&image, box4(arg(call, 0, "box", &null)), scale(1),
                arg(call, 2, "alphabet", &json!(hud_scale::DIGITS)).as_str().unwrap(), arg(call, 3, "gap", &json!(0)).as_u64().unwrap() as usize, arg(call, 4, "clear", &falsy) == true)),
            ("card", "read") => Value::Object(card.read(&image, scale(0))),
            ("scaled", "read") => Value::Object(scaled.read(&image, scale(0))),
            ("scaled", "target") => Value::Object(scaled.target(&image, scale(0))),
            ("tracker", "update") => {
                let tracker = trackers.entry(call["instance"].as_i64().unwrap()).or_default();
                Value::Object(tracker.update(&image, Some(arg(call, 0, "context", &null).clone())))
            }
            (_, "locate_selected_marker") => {
                let near = arg(call, 2, "near", &null);
                let found = marker::locate_selected_marker(&image, arg(call, 0, "selected_asteroid_verified", &falsy) == true,
                    arg(call, 1, "native_equivalent", &falsy) == true, (!near.is_null()).then(|| box4(near)));
                json!({"box": box_value(found.box_), "reason": found.reason, "label_matches": found.label_matches})
            }
            (_, "read_selected_marker") => {
                let (b, classification, reason) = marker::read_selected_marker(&image,
                    arg(call, 0, "selected_asteroid_verified", &falsy) == true, arg(call, 1, "hud_scale", &null).as_f64());
                json!([box_value(b), classification.map_or(Value::Null, |c| c.plain()), reason])
            }
            (_, "classify_selected_marker") => marker::classify_selected_marker(&image, box4(arg(call, 0, "box", &null)),
                arg(call, 1, "marker_location_verified", &falsy) == true, arg(call, 2, "scaled_hud", &falsy) == true).plain(),
            (_, "read_label_distance") => json!(marker::read_label_distance(&image, box4(arg(call, 0, "box", &null)), scale(1), &FONT)),
            other => panic!("{other:?}"),
        };
        if got != call["result"] {
            failures.push(format!("#{index} {} {} {} {}:\n  python {}\n  rust   {}", call["kind"], method, call["args"], call["kwargs"],
                                  call["result"], got));
        }
    }
    report(&failures, calls.len());
}
