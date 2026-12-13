//! actions_snapshot() bodies byte for byte against Python (goldens/manual_assist.json, written by
//! dashboard/parity/manual_assist.py): token hashes, key order, number forms, reasons.

use bsgo::exception::Exception;
use bsgo::manual_assist::{ManualAssistController, Options, RunArgs, Runner};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::tracking::SelectionTrack;
use indexmap::IndexMap;
use serde_json::Value;
use std::sync::Arc;

struct Supports(Vec<String>);

impl Runner for Supports {
    fn run(&self, _name: &str, _args: RunArgs) -> Result<Value, Exception> {
        panic!("no run in a snapshot")
    }
    fn supports(&self, name: &str) -> bool {
        self.0.iter().any(|s| s == name)
    }
}

fn build(spec: &Value) -> Option<Arc<Snapshot>> {
    if spec.is_null() {
        return None;
    }
    let mut fields = IndexMap::new();
    for row in spec["fields"].as_array().unwrap() {
        let field = FieldValue { value: row[1].clone(), observed_at: row[2].as_f64().unwrap(), valid: row[3].as_bool().unwrap(),
                                 reason: row[4].as_str().map(str::to_string) };
        fields.insert(row[0].as_str().unwrap().to_string(), field);
    }
    let (sequence, at) = (spec["sequence"].as_u64().unwrap(), spec["at"].as_f64().unwrap());
    let frame = (spec["frame"][0].as_u64().unwrap() as u32, spec["frame"][1].as_u64().unwrap() as u32);
    let mut row = Snapshot::new(sequence, 1, sequence, at, at, "largehud-20261003", frame, fields);
    row.healthy = spec["healthy"].as_bool().unwrap();
    row.window_id = "42:17".into();
    Some(Arc::new(row))
}

fn track(row: &Snapshot) -> Option<SelectionTrack> {
    let fields = &row.fields;
    Some(SelectionTrack { track_id: fields["selection_track_id"].value.as_u64().unwrap(), context: row.context(),
        established_at: row.acquired_at, last_evidence_at: row.acquired_at,
        signature: fields["target_identity"].value.as_str().unwrap_or_default().into(),
        portrait: fields["target_portrait"].value.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect(),
        selection_revision: None, continuity: "confirmed".into(), reason: "continuous_evidence".into() })
}

#[test]
fn actions_snapshot_bodies_match_python() {
    let golden = bsgo::fixtures::golden("manual_assist.json");
    let root = std::env::temp_dir().join(format!("bsgo-manual-assist-parity-{}", uuid::Uuid::new_v4().simple()));
    for case in golden["cases"].as_array().unwrap() {
        let snapshot = build(&case["scene"]);
        let clock = case["clock"].as_f64().unwrap();
        let mut options = Options::new(Arc::new(move || Ok(snapshot.clone())));
        options.clock = Arc::new(move || clock);
        if let Some(supports) = case["supports"].as_array() {
            options.runner = Some(Arc::new(Supports(supports.iter().map(|s| s.as_str().unwrap().to_string()).collect())));
        }
        options.wheel_point = case.get("wheel_point").cloned().filter(|w| !w.is_null());
        if case.get("track") == Some(&Value::Bool(true)) {
            options.selection_track_provider = Some(Arc::new(|row: &Snapshot| Ok(track(row))));
        }
        let name = case["name"].as_str().unwrap();
        let controller = ManualAssistController::new(root.join(name), options).unwrap();
        let body = String::from_utf8(bsgo::pyjson::api_bytes(&controller.actions_snapshot()).unwrap()).unwrap();
        assert_eq!(body, case["body"].as_str().unwrap(), "{name}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
