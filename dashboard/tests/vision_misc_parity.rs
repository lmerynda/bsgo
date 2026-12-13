//! dialogs, squad_targets and galaxy_map image calls recorded by dashboard/parity/vision_misc.py
//! (test_dialogs, test_squad_targets, test_galaxy_map, and every fixture frame) give Python's results.

mod common;

use bsgo::{dialogs, galaxy_map, squad_targets};
use common::{Images, report};
use serde_json::{Value, json};

fn point(value: &Value) -> Option<(f64, f64)> {
    value.as_array().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
}

fn pair(value: Option<(i64, i64)>) -> Value {
    value.map_or(Value::Null, |(x, y)| json!([x, y]))
}

#[test]
fn dialog_squad_and_map_calls_match_python() {
    let data = bsgo::fixtures::golden("vision_misc.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let image = (!call["image"].is_null()).then(|| images.get(&call["image"]));
        let image = image.as_deref();
        let args = call["args"].as_array().unwrap();
        let got = match call["method"].as_str().unwrap() {
            "dialog_shown" => json!(dialogs::dialog_shown(image, args.first().and_then(Value::as_f64))),
            "connection_lost" => json!(dialogs::connection_lost(image)),
            "read_squad_targets" => Value::Object(squad_targets::read_squad_targets(image.unwrap(), args.first().and_then(Value::as_f64))),
            "card_shown" => json!(galaxy_map::card_shown(image, point(&args[0]), args[1].as_f64().unwrap())),
            "jump_rows" => Value::Array(galaxy_map::jump_rows(image, point(&args[0]), args[1].as_f64().unwrap())
                .into_iter().map(|p| pair(Some(p))).collect()),
            "beacon_point" => pair(galaxy_map::beacon_point(image, point(&args[0]), args[1].as_f64().unwrap())),
            "colonial" => json!(galaxy_map::colonial(image.unwrap(), args[0].as_str())),
            "map_area" => galaxy_map::map_area(image).map_or(Value::Null, |a| json!([a.0, a.1, a.2, a.3])),
            "sector_point" => pair(galaxy_map::sector_point(image, args[0].as_str())),
            "red_share" => bsgo::pyjson::float(galaxy_map::red_share(image.unwrap())),
            "map_shown" => json!(galaxy_map::map_shown(image)),
            other => panic!("{other}"),
        };
        if got != call["result"] {
            failures.push(format!("#{index} {} {:?}:\n  python {}\n  rust   {}", call["method"], args, call["result"], got));
        }
    }
    report(&failures, calls.len());
}
