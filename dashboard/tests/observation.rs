//! observation_api, game_observation and live_frame bodies byte-identical to Python
//! (dashboard/parity/observation.py: the provider variants of test_observation_api.py,
//! test_selected_scan_display.py and test_selected_scan_resources.py, plus shared
//! snapshot projections), and the feed's own behaviour.

use bsgo::fixtures::golden;
use bsgo::game_observation::py::Num;
use bsgo::game_observation::{GameObservationFeed, game_state_view, snapshot_payload};
use bsgo::observation_api::{observation_schema, observation_snapshot};
use bsgo::pyjson::{self, API};
use bsgo::state::{FieldValue, Snapshot};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn num(value: &Value) -> Num {
    value.as_i64().map_or_else(|| Num::Float(value.as_f64().unwrap()), Num::Int)
}

fn dumps(value: &Value) -> String {
    pyjson::dumps(value, API).unwrap()
}

fn without_time(body: &Value) -> Value {
    let mut body = body.clone();
    let stamp = body["generated_at_utc"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(stamp).is_ok() && stamp.ends_with("+00:00"), "{stamp}");
    body["generated_at_utc"] = json!("<utc>");
    body
}

#[test]
fn observation_bodies_match_python_for_every_provider_variant() {
    let cases = golden("observation.json");
    let cases = cases["observation"].as_array().unwrap();
    assert_eq!(cases.len(), 52);
    for case in cases {
        let errors = case["source_errors"].as_object();
        let actions_at = (!case["actions_collected_at"].is_null()).then(|| num(&case["actions_collected_at"]));
        let body = observation_snapshot(&case["startup"], &case["mode"], &case["actions"], num(&case["collected_at"]),
                                        num(&case["started_at"]), actions_at, errors);
        assert_eq!(dumps(&without_time(&body)), case["expected"].as_str().unwrap(), "{}", case["name"]);
    }
}

#[test]
fn observation_reads_providers_without_changing_them() {
    let cases = golden("observation.json");
    let case = &cases["observation"][0];
    let (startup, mode, actions) = (case["startup"].clone(), case["mode"].clone(), case["actions"].clone());
    let body = observation_snapshot(&startup, &mode, &actions, Num::Int(100), Num::Float(99.9), None, None);
    assert_eq!((&startup, &mode, &actions), (&case["startup"], &case["mode"], &case["actions"]));
    assert_eq!(body["status"], "ok");
    assert_eq!(body["routines"]["approach_current_target"]["machine_ready"], true);
    assert!(body["routines"]["approach_current_target"].get("start_allowed").is_none());
}

fn snapshot(spec: &Value) -> Option<Snapshot> {
    if spec.is_null() {
        return None;
    }
    let mut fields = IndexMap::new();
    for (name, field) in spec["fields"].as_object().unwrap() {
        fields.insert(name.clone(), FieldValue { value: field["value"].clone(), observed_at: field["observed_at"].as_f64().unwrap(),
            valid: field["valid"].as_bool().unwrap(), reason: field["reason"].as_str().map(str::to_string) });
    }
    let u = |key: &str| spec[key].as_u64().unwrap();
    let f = |key: &str| spec[key].as_f64().unwrap();
    let mut snapshot = Snapshot::new(u("sequence"), u("session_epoch"), u("acquisition_sequence"), f("acquired_at"),
        f("published_at"), spec["layout"].as_str().unwrap(), (spec["frame_size"][0].as_u64().unwrap() as u32,
        spec["frame_size"][1].as_u64().unwrap() as u32), fields);
    snapshot.healthy = spec["healthy"].as_bool().unwrap();
    snapshot.reason = spec["reason"].as_str().map(str::to_string);
    snapshot.window_id = spec["window_id"].as_str().unwrap().into();
    Some(snapshot.validate().unwrap())
}

#[test]
fn shared_snapshot_payload_and_game_state_match_python() {
    let cases = golden("observation.json");
    let cases = cases["snapshots"].as_array().unwrap();
    assert_eq!(cases.len(), 20);
    for case in cases {
        let snapshot = snapshot(&case["snapshot"]);
        let now = case["now"].as_f64().unwrap();
        assert_eq!(dumps(&snapshot_payload(snapshot.as_ref(), now)), case["payload"].as_str().unwrap(), "{}", case["name"]);
        assert_eq!(dumps(&game_state_view(snapshot.as_ref(), now)), case["game_state"].as_str().unwrap(), "{}", case["name"]);
    }
}

#[test]
fn schema_matches_python() {
    assert_eq!(dumps(observation_schema()), golden("observation.json")["schema"].as_str().unwrap());
}

#[test]
fn feed_serves_the_latest_snapshot_until_disconnected() {
    let now = Arc::new(AtomicU64::new(10.5f64.to_bits()));
    let clock = Arc::clone(&now);
    let feed = GameObservationFeed::new(Box::new(move || f64::from_bits(clock.load(Ordering::SeqCst))));
    assert_eq!(feed.snapshot(), Value::Null);
    assert_eq!(feed.game_state_snapshot()["status"], "unavailable");
    let mut fields = IndexMap::new();
    fields.insert("speed".to_string(), FieldValue::new(json!(0), 10.).unwrap());
    feed.store.publish(Snapshot::new(1, 1, 1, 10., 10.01, "fixture", (2560, 1440), fields), Vec::new()).unwrap();
    assert_eq!(feed.snapshot()["fields"]["speed"],
               json!({"value": 0, "valid": true, "reason": null, "observed_at": 10.0, "fresh": true}));
    let state = feed.game_state_snapshot();
    assert_eq!((&state["status"], &state["read_only"], &state["input_authorized"], &state["server_monotonic"]),
               (&json!("current"), &json!(true), &json!(false), &json!(10.5)));
    now.store(12.0f64.to_bits(), Ordering::SeqCst);
    assert_eq!(feed.game_state_snapshot()["status"], "unavailable");
    feed.disconnect("source_failure: NativeCaptureError: Window capture timed out");
    assert!(!feed.connected());
    assert_eq!(feed.snapshot(), Value::Null);
    assert_eq!(feed.frames.snapshot()["reason"], "source_failure: NativeCaptureError: Window capture timed out");
}
