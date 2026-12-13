//! combat_log reader calls recorded by dashboard/parity/combat_log.py (test_combat_log's LANCZOS-resized
//! case and every fixture frame at least 1280 wide, with and without its HUD factor) give Python's results.

mod common;

use bsgo::combat_log::{self, RewardLine, Words};
use common::{Images, report};
use serde_json::{Value, json};

#[test]
fn combat_log_calls_match_python() {
    let data = bsgo::fixtures::golden("combat_log.json");
    let mut images = Images::new(data["images"].as_object().unwrap());
    let calls = data["calls"].as_array().unwrap();
    let none: Words = Vec::new();
    let mut failures = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let image = images.get(&call["image"]);
        let method = call["method"].as_str().unwrap();
        let scale = call["args"][0].as_f64();
        let got = match method {
            "read_rewards" => {
                let words = if call["no_words"] == true { &none } else { &*combat_log::KNOWN_WORDS };
                Value::Array(combat_log::read_rewards_with(&image, scale, words).iter().map(RewardLine::plain).collect())
            }
            "active_tab" => json!(combat_log::active_tab(&image, scale)),
            "combat_log_tab_point" => {
                let (x, y) = combat_log::combat_log_tab_point(&image, scale);
                json!([x, y])
            }
            "rammed" => json!(combat_log::rammed(&image, scale)),
            other => panic!("{other}"),
        };
        if got != call["result"] {
            failures.push(format!("#{index} {method} {}:\n  python {}\n  rust   {}", call["args"], call["result"], got));
        }
    }
    report(&failures, calls.len());
}
