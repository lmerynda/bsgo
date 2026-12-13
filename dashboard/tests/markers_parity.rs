//! spectris_vision and factions calls recorded by dashboard/parity/markers.py (test_spectris_vision,
//! test_factions, test_spectris_farm, test_npc_fight, test_auto_scan_ui and every fixture frame at
//! least 1280 wide) give Python's results, hostile_markers' diagnostics included.

mod common;

use bsgo::factions::enemy_markers;
use bsgo::spectris_vision::{self as vision, Colour, Marker};
use common::{Images, report};
use serde_json::{Map, Value};

fn plain(markers: &[Marker]) -> Value {
    Value::Array(markers.iter().map(Marker::plain).collect())
}

/// The call's argument `name`: positional `index` after the image, else the keyword.
fn arg<'a>(call: &'a Value, index: usize, name: &str) -> &'a Value {
    call["args"].as_array().unwrap().get(index).or_else(|| call["kwargs"].get(name)).unwrap_or(&Value::Null)
}

#[test]
fn marker_calls_match_python() {
    let data = bsgo::fixtures::golden("markers.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let image = images.get(&call["image"]);
        let method = call["method"].as_str().unwrap();
        let scale = arg(call, 0, "scale").as_f64().unwrap();
        let colour = || Colour::parse(arg(call, 1, "colour").as_str().unwrap()).unwrap();
        let mut diagnostics = Map::new();
        let got = match method {
            "colour_markers" => plain(&vision::colour_markers(&image, scale, colour(), None)),
            "all_labels" => plain(&vision::all_labels(&image, scale, colour(), None)),
            "enemy_markers" => plain(&enemy_markers(&image, scale, None)),
            "hostile_markers" => {
                let colour = Colour::parse(call["kwargs"]["colour"].as_str().unwrap()).unwrap();
                plain(&vision::hostile_markers(&image, scale, None, colour, Some(&mut diagnostics)))
            }
            other => panic!("{other}"),
        };
        if got != call["result"] || (method == "hostile_markers" && Value::Object(diagnostics.clone()) != call["diagnostics"]) {
            failures.push(format!("#{index} {method} {} {}:\n  python {} {}\n  rust   {} {:?}", call["args"], call["kwargs"],
                                  call["result"], call["diagnostics"], got, diagnostics));
        }
    }
    report(&failures, calls.len());
}
