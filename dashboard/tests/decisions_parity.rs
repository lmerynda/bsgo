//! Replays parity/decisions.py's seeded inputs through the Rust policy, tracking,
//! readiness, scan_catalog and npc_farm ports and checks every decision Python made.

use bsgo::execution::{default_bindings, synthetic_bindings};
use bsgo::npc_farm::{NpcFarm, Observation, Target};
use bsgo::policy::ApproachPolicy;
use bsgo::readiness::{RouteAssessment, assess_preflight};
use bsgo::scan_catalog::{CandidateObservation, ScanCatalog};
use bsgo::state::{FieldValue, ObservationContext, Snapshot};
use bsgo::tracking::SelectionTracker;
use serde_json::{Value, json};

fn golden(name: &str) -> Vec<Value> {
    let path = format!("{}/tests/goldens/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap().as_array().unwrap().clone()
}

fn f(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn snapshot(spec: &Value) -> Snapshot {
    let fields = spec["fields"].as_object().unwrap().iter().map(|(name, row)| {
        (name.clone(), FieldValue { value: if row[2] == json!(true) { row[0].clone() } else { Value::Null }, observed_at: f(&row[1]),
                                    valid: row[2] == json!(true), reason: row[3].as_str().map(str::to_string) })
    }).collect();
    let size = (spec["frame_size"][0].as_u64().unwrap() as u32, spec["frame_size"][1].as_u64().unwrap() as u32);
    let mut snapshot = Snapshot::new(spec["sequence"].as_u64().unwrap(), spec["session_epoch"].as_u64().unwrap(),
                                     spec["acquisition_sequence"].as_u64().unwrap(), f(&spec["acquired_at"]),
                                     f(&spec["published_at"]), spec["layout"].as_str().unwrap(), size, fields);
    snapshot.healthy = spec["healthy"] == json!(true);
    snapshot.reason = spec["reason"].as_str().map(str::to_string);
    snapshot.window_id = spec["window_id"].as_str().unwrap().into();
    snapshot
}

#[test]
fn approach_policy_decides_as_python() {
    let cases = golden("policy");
    let mut decided = 0;
    for (index, case) in cases.iter().enumerate() {
        let mut policy = ApproachPolicy::default_bounds().unwrap();
        let mut got = Vec::new();
        for row in case["rows"].as_array().unwrap() {
            match policy.decide(&snapshot(&row["snapshot"]), f(&row["now"])) {
                Ok(decision) => got.push(json!(decision)),
                Err(error) => {
                    got.push(json!(format!("error: {error}")));
                    break;
                }
            }
        }
        decided += got.len();
        assert_eq!(Value::Array(got), case["decisions"], "trace {index}");
    }
    assert!(decided > 500, "{decided}");
}

#[test]
fn selection_tracking_follows_python() {
    for (index, case) in golden("tracking").iter().enumerate() {
        let mut tracker = SelectionTracker::default();
        for (step, (row, expected)) in case["rows"].as_array().unwrap().iter().zip(case["tracks"].as_array().unwrap()).enumerate() {
            let control: Vec<String> = row["control"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
            let track = tracker.update(&snapshot(&row["snapshot"]), f(&row["now"]), &control);
            let got = track.map_or(Value::Null, |t| json!({"track_id": t.track_id, "established_at": t.established_at,
                "last_evidence_at": t.last_evidence_at, "signature": t.signature, "selection_revision": t.selection_revision,
                "continuity": t.continuity, "reason": t.reason}));
            assert_eq!(&got, expected, "case {index} step {step}");
        }
    }
}

#[test]
fn preflight_lists_the_same_checks_as_python() {
    let cases = golden("readiness");
    for (index, case) in cases.iter().enumerate() {
        let snap = (!case["snapshot"].is_null()).then(|| snapshot(&case["snapshot"]));
        let context = ObservationContext::new(1, "original", (2560, 1440), case["window_id"].as_str().unwrap(), 0).unwrap();
        let route = (!case["route"].is_null()).then(|| {
            let r = &case["route"];
            RouteAssessment::new(context.clone(), r["selection_revision"].as_i64(), f(&r["assessed_at"]), f(&r["expires_at"]),
                                 r["source"].as_str().unwrap(), r["clear"] == json!(true)).unwrap()
        });
        let bindings = match case["bindings"].as_str() {
            Some("synthetic") => Some(synthetic_bindings()),
            Some("default") => Some(default_bindings()),
            _ => None,
        };
        let report = assess_preflight(snap.as_ref(), f(&case["now"]), route.as_ref(), case["equipment"].as_object(), bindings.as_ref(),
                                      None, case["capabilities"].as_object(), case["event_gap"] == json!(true));
        let got = json!({"observation_sequence": report.observation_sequence, "ready": report.ready,
                         "checks": report.checks.iter().map(|c| json!([c.name, c.state, c.reason])).collect::<Vec<_>>()});
        assert_eq!(got, case["report"], "case {index}");
    }
    assert!(cases.iter().any(|c| c["report"]["ready"] == json!(true)));
}

#[test]
fn the_scan_catalog_keeps_the_same_candidates_as_python() {
    let context = ObservationContext::new(1, "original", (2560, 1440), "synthetic:1", 0).unwrap();
    for (index, case) in golden("scan_catalog").iter().enumerate() {
        let mut catalog = ScanCatalog::new(2.0, 256).unwrap();
        let mut got = Vec::new();
        for batch in case["batches"].as_array().unwrap() {
            let now = f(&batch["now"]);
            let rows: Vec<CandidateObservation> = batch["rows"].as_array().unwrap().iter().map(|r| {
                let b: Vec<i64> = r["box"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
                let mut row = CandidateObservation::new(context.clone(), r["view_revision"].as_u64().unwrap(),
                    r["acquisition_sequence"].as_u64().unwrap(), f(&r["acquired_at"]), r["image_reference"].as_str().unwrap(),
                    [b[0], b[1], b[2], b[3]], r["visual_signature"].as_str().unwrap());
                row.distance = r["distance"].as_f64();
                row.scan_state = r["scan_state"].as_str().unwrap().into();
                row.resource = r["resource"].as_str().map(str::to_string);
                row
            }).collect();
            got.push(match catalog.observe(&rows, now) {
                Ok(entries) => json!(entries.iter().map(|e| json!([e.candidate_id, e.scan_state, e.resource, e.scan_image_reference,
                                                                   [e.click().0, e.click().1]])).collect::<Vec<_>>()),
                Err(error) => json!(format!("error: {error}")),
            });
            got.push(json!(catalog.entries(now).unwrap().iter().map(|e| e.candidate_id.clone()).collect::<Vec<_>>()));
        }
        assert_eq!(Value::Array(got), case["results"], "case {index}");
    }
}

#[test]
fn the_npc_farm_presses_and_stops_as_python() {
    for (index, case) in golden("npc_farm").iter().enumerate() {
        let mut farm = NpcFarm::default_farm(Box::new(|lo, _| lo));
        farm.start(0.0, case["repeat"] == json!(true));
        let mut at = 0.0;
        for (step, expected) in case["steps"].as_array().unwrap().iter().enumerate() {
            let o = &expected["observation"];
            at = f(&o["at"]);
            let target = (!o["target"].is_null()).then(|| {
                let t = &o["target"];
                Target { identity: t["identity"].as_str().unwrap().into(), name: t["name"].as_str().unwrap().into(),
                         distance: t["distance"].as_f64(), hp: f(&t["hp"]), npc: t["npc"] == json!(true),
                         hostile: t["hostile"] == json!(true), identity_confirmed: t["identity_confirmed"] == json!(true) }
            });
            let obs = Observation { sequence: o["sequence"].as_i64().unwrap(), at, session: "s".into(), target,
                                    readable: o["readable"] == json!(true), selection_ack: o["selection_ack"].as_u64() };
            let intent = farm.tick(Some(&obs), at).map_or(Value::Null, |p| p.plain());
            assert_eq!(json!({"intent": intent, "phase": farm.phase, "reason": farm.reason}),
                       json!({"intent": expected["intent"], "phase": expected["phase"], "reason": expected["reason"]}),
                       "case {index} step {step}");
        }
        assert_eq!(farm.snapshot(at), case["snapshot"], "case {index} snapshot");
    }
}
