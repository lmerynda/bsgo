//! sector calls recorded by dashboard/parity/sector.py (test_sector, test_travel, test_ship_change
//! and every fixture frame at least 640 wide) give Python's results.

mod common;

use bsgo::sector;
use common::{Images, report};
use serde_json::{Value, json};

#[test]
fn sector_calls_match_python() {
    let data = bsgo::fixtures::golden("sector.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let image = images.get(&call["image"]);
        let method = call["method"].as_str().unwrap();
        let got = match method {
            "read_sector" => json!(sector::read_sector(&image, None)),
            "glyphs" => Value::Array(sector::glyphs(&image).iter().map(|(gap, raster)| {
                let rows: Vec<String> = (0..raster.height)
                    .map(|y| (0..raster.width).map(|x| if raster.get(y, x) { '1' } else { '0' }).collect()).collect();
                json!([gap.map(bsgo::pyjson::float), rows])
            }).collect()),
            other => panic!("{other}"),
        };
        if got != call["result"] {
            failures.push(format!("#{index} {method}:\n  python {}\n  rust   {}", call["result"], got));
        }
    }
    report(&failures, calls.len());
}
