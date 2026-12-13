//! visible_scan_vision calls recorded by dashboard/parity/visible_scan.py (test_visible_scan,
//! test_hud_scale, and every 16:9 fixture frame at least 2560 wide) give Python's results.

mod common;

use bsgo::visible_scan_vision as vision;
use common::{Images, report};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The call's argument `name`: positional `index` after the image, else the keyword, else `default`.
fn arg<'a>(call: &'a Value, index: usize, name: &str, default: &'a Value) -> &'a Value {
    call["args"].as_array().unwrap().get(index).or_else(|| call["kwargs"].get(name)).unwrap_or(default)
}

/// A same_view argument: a key into the golden's fingerprint table, or None.
fn fingerprint(data: &Value, key: &Value) -> Option<Vec<u8>> {
    Some(common::base64(data["fingerprints"][key.as_str()?].as_str().unwrap()))
}

/// A fingerprint as the golden holds it: its sha256.
fn digest(bytes: Option<Vec<u8>>) -> Value {
    bytes.map_or(Value::Null, |b| json!(format!("{:x}", Sha256::digest(&b))))
}

#[test]
fn visible_scan_calls_match_python() {
    let data = bsgo::fixtures::golden("visible_scan.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let (null, yes, no) = (Value::Null, Value::Bool(true), Value::Bool(false));
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let method = call["method"].as_str().unwrap();
        if method == "same_view" {
            let args = call["args"].as_array().unwrap();
            let got = json!(vision::same_view(fingerprint(&data, &args[0]).as_deref(), fingerprint(&data, &args[1]).as_deref()));
            if got != call["result"] {
                failures.push(format!("#{index} same_view: python {} rust {}", call["result"], got));
            }
            continue;
        }
        let image = images.get(&call["image"]);
        let got = match method {
            "visible_rock_candidates" => json!(vision::visible_rock_candidates(&image).iter().map(|c| c.plain()).collect::<Vec<_>>()),
            "scanned_rocks" => {
                let resources: Option<Vec<&str>> = arg(call, 0, "resources", &null).as_array()
                    .map(|r| r.iter().map(|v| v.as_str().unwrap()).collect());
                let minimum = arg(call, 1, "minimum_area", &json!(60)).as_i64().unwrap();
                json!(vision::scanned_rocks(&image, resources.as_deref(), minimum).iter().map(|r| r.plain()).collect::<Vec<_>>())
            }
            "dense_heading" => vision::dense_heading(&image, arg(call, 0, "radius", &json!(350)).as_f64().unwrap(),
                arg(call, 1, "minimum", &json!(3)).as_u64().unwrap() as usize, None, arg(call, 3, "straight", &no) == true)
                .unwrap_or(Value::Null),
            "turn_point" => vision::turn_point(&image).unwrap_or(Value::Null),
            "pitch_point" => vision::pitch_point(&image, arg(call, 0, "up", &yes) == true).unwrap_or(Value::Null),
            "darkest_turn_point" => vision::darkest_turn_point(&image).unwrap_or(Value::Null),
            "view_brightness" => json!(vision::view_brightness(&image)),
            "card_brightness" => json!(vision::card_brightness(&image)),
            "view_fingerprint" => digest(vision::view_fingerprint(&image)),
            other => panic!("{other}"),
        };
        if got != call["result"] {
            failures.push(format!("#{index} {method} {} {}:\n  python {}\n  rust   {}", call["args"], call["kwargs"], call["result"], got));
        }
    }
    report(&failures, calls.len());
}
