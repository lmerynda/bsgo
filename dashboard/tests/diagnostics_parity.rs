//! parity/diagnostics.py's cases through the Rust diagnostics port: recognition failures,
//! terminal result summaries and observation status match Python key for key, and one
//! DiagnosticRun session leaves the same files, journal events and report.

use bsgo::diagnostics::{DiagnosticRun, FrameSource, Settings, observation_status, recognition_failures, terminal_result_summary};
use bsgo::state::{FieldValue, Snapshot};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;

fn golden() -> Value {
    let path = format!("{}/tests/goldens/diagnostics.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn snapshot(spec: &Value) -> Snapshot {
    let fields = spec["fields"].as_object().unwrap().iter().map(|(name, row)| {
        (name.clone(), FieldValue { value: if row[2] == json!(true) { row[0].clone() } else { Value::Null },
                                    observed_at: row[1].as_f64().unwrap(), valid: row[2] == json!(true),
                                    reason: row[3].as_str().map(str::to_string) })
    }).collect();
    let mut snapshot = Snapshot::new(spec["sequence"].as_u64().unwrap(), 1, spec["acquisition_sequence"].as_u64().unwrap(),
                                     spec["acquired_at"].as_f64().unwrap(), spec["published_at"].as_f64().unwrap(), "original",
                                     (2560, 1440), fields);
    snapshot.healthy = spec["healthy"] == json!(true);
    snapshot.reason = spec["reason"].as_str().map(str::to_string);
    snapshot.window_id = spec["window_id"].as_str().unwrap().into();
    snapshot
}

/// Same values and the same key order everywhere.
fn same(got: &Value, want: &Value, what: &str) {
    assert_eq!(serde_json::to_string(got).unwrap(), serde_json::to_string(want).unwrap(), "{what}");
}

#[test]
fn pure_functions_match_python() {
    let golden = golden();
    for case in golden["recognition_failures"].as_array().unwrap() {
        let failures: Map<String, Value> = recognition_failures(&snapshot(&case["snapshot"])).into_iter().map(|(k, v)| (k, json!(v))).collect();
        same(&Value::Object(failures), &case["failures"], &case["snapshot"].to_string());
    }
    for case in golden["terminal_result_summary"].as_array().unwrap() {
        same(&terminal_result_summary(&case["result"]), &case["summary"], &case["result"].to_string());
    }
    for case in golden["observation_status"].as_array().unwrap() {
        let manifest = json!({"configuration": case["configuration"]});
        let status = observation_status(&manifest, Some(&snapshot(&case["snapshot"])), case["now"].as_f64().unwrap());
        same(&status, &case["status"], &case["snapshot"].to_string());
    }
}

fn strip(value: &Value, keys: &[&str]) -> Value {
    let mut value = value.clone();
    for key in keys {
        value.as_object_mut().unwrap().shift_remove(*key);
    }
    value
}

fn files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            if relative != "trace" {
                files(root, &path, out);
            }
        } else {
            out.push(relative);
        }
    }
}

#[test]
fn a_diagnostic_session_leaves_what_python_does() {
    let golden = golden();
    let want = &golden["session"];
    let base = std::env::temp_dir().join(format!("bsgo-diagnostics-parity-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base).unwrap();
    }
    std::fs::create_dir_all(&base).unwrap();
    let saved = base.join("saved.png");
    std::fs::write(&saved, b"\x89PNG fake saved frame bytes").unwrap();
    let settings = Settings { frame_capacity: 10, max_frames: Some(2), max_failed_frames: Some(1), ..Settings::default() };
    let run = DiagnosticRun::new(&base.join("run"), "synthetic_session", &json!({"maximum_image_age": 1.5, "note": "Ä"}), settings).unwrap();
    for row in want["rows"].as_array().unwrap() {
        let source = match row["source"].as_str().unwrap() {
            "saved" => FrameSource::Saved(saved.clone()),
            "native" => FrameSource::Native { width: 2, height: 1, rgb: Arc::from(vec![255, 0, 0, 0, 0, 255]) },
            _ => FrameSource::Unavailable,
        };
        run.observation(&snapshot(&row["snapshot"]), Vec::new(), &source, &json!({"recognition": 0.25}));
    }
    let mut shutdown = Map::new();
    shutdown.insert("runtime".into(), json!(true));
    let report = run.close(&shutdown, &json!({"state": "completed", "warning": "slow disk", "firing_state_after_probe": "off"}), None, 2.0).unwrap();
    let python = &want["report"];

    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&report), keys(python));
    for name in ["mode", "observation", "control", "runtime", "preflight", "worker", "latest_observation_sequence", "input_pending",
                 "input_history", "input_delivery_read_error", "actions", "frames", "diagnostic_journal_dropped", "status_write_errors",
                 "status_write_error", "result", "error", "shutdown", "complete_diagnostics", "input_requests", "lifecycle"] {
        same(&report[name], &python[name], name);
    }
    let execution_keys = ["phase_entered_monotonic", "phase_entered_utc", "updated_monotonic", "updated_utc"];
    same(&strip(&report["execution"], &execution_keys), &strip(&python["execution"], &execution_keys), "execution");
    let trace_keys = ["run_id", "segments", "first_segment", "last_segment"];
    same(&strip(&report["trace"], &trace_keys), &strip(&python["trace"], &trace_keys), "trace");
    let frame_keys = ["sha256"];
    same(&strip(&report["last_retained_frame"], &frame_keys), &strip(&python["last_retained_frame"], &frame_keys), "last frame");

    let dir = run.directory.clone();
    let mut listed = Vec::new();
    files(&dir, &dir, &mut listed);
    listed.sort();
    assert_eq!(json!(listed), want["files"]);

    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(keys(&manifest), keys(&want["manifest"]));
    for name in ["schema_version", "mode", "synthetic", "configuration", "retention", "time_domains", "lifecycle", "source_identity"] {
        same(&manifest[name], &want["manifest"][name], name);
    }
    // The same calibration bytes; Python's key named its old place.
    assert_eq!(manifest["source_sha256"]["dashboard/assets/ship-telemetry-calibration.json"],
               want["manifest"]["source_sha256"]["bsgo_offline/ship-telemetry-calibration.json"]);
    for name in ["hud-reader/templates.json", "hud-reader/restart-calibration.json", "hud-reader/largehud-calibration.json"] {
        assert_eq!(manifest["source_sha256"][name], want["manifest"]["source_sha256"][name], "{name}");
    }
    assert!(manifest["source_sha256"]["dashboard/src/diagnostics.rs"].as_str().is_some_and(|h| h.len() == 64));

    for (name, python_sidecar) in want["sidecars"].as_object().unwrap() {
        let ours: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap();
        assert_eq!(keys(&ours), keys(python_sidecar));
        let varying = ["run_id", "saved_utc", "source_sha256"];
        same(&strip(&ours, &varying), &strip(python_sidecar, &varying), name);
        assert_eq!(ours["sha256"], want["saved_sha256"]);
    }

    // The writer thread interleaves its events with the observations, so each kind is
    // compared in its own order.
    let run_id = run.journal.run_id.clone();
    let events: Vec<Value> = bsgo::trace::iter_trace_events(&dir.join("trace"), &run_id).unwrap().into_iter().map(|e| e["payload"].clone()).collect();
    let python_events = want["events"].as_array().unwrap();
    for kind in ["observation", "frame_retained", "run_shutdown"] {
        let pick = |rows: &[Value]| -> Vec<Value> {
            rows.iter().filter(|e| e["event"] == json!(kind)).map(|e| {
                let mut e = strip(e, &["run_id"]);
                if e["path"].as_str().is_some_and(|p| p.ends_with(".png")) {
                    e = strip(&e, &["sha256"]);
                }
                e
            }).collect()
        };
        let (ours, theirs) = (pick(&events), pick(python_events));
        assert_eq!(ours.len(), theirs.len(), "{kind}");
        for (a, b) in ours.iter().zip(&theirs) {
            same(a, b, kind);
        }
    }
    drop(run);
    std::fs::remove_dir_all(&base).unwrap();
}

struct Requests;

impl bsgo::diagnostics::InputRequests for Requests {
    fn records(&self) -> Vec<Value> {
        vec![json!({"sequence": 1, "kind": "key_down"}), json!({"sequence": 2, "kind": "key_up"})]
    }
    fn pending_requests(&self) -> u64 {
        1
    }
    fn history_stats(&self) -> Value {
        json!({"logging_gaps": 0})
    }
}

struct Broken;

impl bsgo::diagnostics::Deliveries for Broken {
    fn deliveries(&self) -> Result<Vec<Value>, String> {
        Err("RuntimeError: dispatcher gone".into())
    }
}

#[test]
fn an_attached_sampler_publishes_live_status_and_a_read_error_blocks_the_run() {
    let base = std::env::temp_dir().join(format!("bsgo-diagnostics-sampler-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base).unwrap();
    }
    let run = DiagnosticRun::new(&base, "live_scan", &json!({}), Settings { status_interval: 0.05, ..Settings::default() }).unwrap();
    let store = Arc::new(bsgo::state::SnapshotStore::new(16).unwrap());
    let now = bsgo::clock::monotonic();
    let mut fields = indexmap::IndexMap::new();
    fields.insert("speed".to_string(), FieldValue::new(json!(0), now).unwrap());
    store.publish(Snapshot::new(1, 1, 1, now, now, "original", (2560, 1440), fields), Vec::new()).unwrap();
    run.attach(None, Some(store), None, Some(Arc::new(Requests)), None).unwrap();
    assert_eq!(run.attach(None, None, None, None, None).unwrap_err(), "diagnostics_already_attached_or_closed");
    run.attach_dispatcher(Arc::new(Broken));
    let status_path = base.join("status.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !status_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let status: Value = serde_json::from_str(&std::fs::read_to_string(&status_path).unwrap()).unwrap();
    assert_eq!(status["mode"], "live_scan");
    assert_eq!(status["latest_observation_sequence"], 1);
    assert_eq!(status["observation"]["fields"]["speed"]["fresh"], true);
    assert_eq!(status["execution"]["last_input_intent"], json!({"sequence": 2, "kind": "key_up"}));
    assert_eq!(status["input_pending"], 1);
    let report = run.close(&Map::new(), &json!({"state": "completed"}), None, 2.0).unwrap();
    assert_eq!(report["input_delivery_read_error"], "RuntimeError: dispatcher gone");
    assert_eq!(report["complete_diagnostics"], false);
    assert_eq!((report["execution"]["phase"].as_str(), report["execution"]["reason"].as_str()),
               (Some("blocked"), Some("incomplete_diagnostic_evidence")));
    assert_eq!(report["shutdown"], json!({"status_sampler": true, "frame_writer": true, "trace_writer": true}));
    assert_eq!(report["input_requests"].as_array().unwrap().len(), 2);
    drop(run);
    std::fs::remove_dir_all(&base).unwrap();
}
