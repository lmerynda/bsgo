//! tests/goldens/trace/ was written by Python's TraceJournal (parity/trace.py). The Rust
//! reader must read it as Python does, its ZIP packages must pass the Rust verification,
//! and a Rust journal fed the same events must lay out the same files, manifests, lines
//! and stats (run id and timestamps aside).

use bsgo::trace::{TraceJournal, iter_trace_events, verify_archive};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn golden() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens");
    (root.join("trace"), serde_json::from_str(&std::fs::read_to_string(root.join("trace.json")).unwrap()).unwrap())
}

fn without_time(mut events: Vec<Value>) -> Vec<Value> {
    for event in &mut events {
        assert!(event["recorded_at"].is_f64());
        event.as_object_mut().unwrap().remove("recorded_at");
    }
    events
}

#[test]
fn python_journals_read_and_verify_in_rust() {
    let (folder, golden) = golden();
    let run_id = golden["run_id"].as_str().unwrap();
    assert_eq!(iter_trace_events(&folder, run_id).unwrap(), golden["events"].as_array().unwrap().clone());
    for (name, manifest) in golden["manifests"].as_object().unwrap() {
        verify_archive(&folder.join(name), manifest).unwrap();
        let mut wrong = manifest.clone();
        wrong["event_count"] = json!(99);
        assert_eq!(verify_archive(&folder.join(name), &wrong).unwrap_err(), "OSError: Archive manifest does not match the sealed package");
    }
}

#[test]
fn a_rust_journal_lays_out_what_python_does() {
    let (_, golden) = golden();
    let python_run = golden["run_id"].as_str().unwrap();
    let dir = std::env::temp_dir().join(format!("bsgo-trace-parity-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let journal = TraceJournal::new(&dir, 64000, 5, 300, 200).unwrap();
    for index in 0..12 {
        journal.submit(&json!({"event": "tick", "index": index, "name": "Ärger ok", "at": index as f64 / 4.0}));
    }
    journal.submit(&json!([1]));
    journal.submit(&json!({"blob": "x".repeat(300)}));
    journal.submit(&json!({"event": "last", "nested": {"list": [1, 2.5, null, true]}}));
    assert_eq!(journal.close(5.0), Ok(true));
    let run = journal.run_id.clone();
    let rename = |text: &str| text.replace(&run, python_run);
    let mut files: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| rename(&e.unwrap().file_name().to_string_lossy())).collect();
    files.sort();
    assert_eq!(json!(files), golden["files"]);
    // Segment sizes carry the monotonic timestamps' digits, so they are compared by
    // verification against each archive's own manifest, not across languages.
    let unsized_manifest = |manifest: &Value| {
        let mut manifest = manifest.clone();
        for segment in manifest["segments"].as_array_mut().unwrap() {
            assert!(segment.as_object_mut().unwrap().remove("bytes").unwrap().as_u64().unwrap() > 0);
        }
        manifest
    };
    for (name, manifest) in golden["manifests"].as_object().unwrap() {
        let path = dir.join(name.replace(python_run, &run));
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let ours: Value = serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
        verify_archive(&path, &ours).unwrap();
        let renamed: Value = serde_json::from_str(&rename(&ours.to_string())).unwrap();
        assert_eq!(unsized_manifest(&renamed), unsized_manifest(manifest));
    }
    let ours = without_time(iter_trace_events(&dir, &run).unwrap());
    assert_eq!(ours, without_time(golden["events"].as_array().unwrap().clone()));
    let stats: Value = serde_json::from_str(&rename(&journal.stats().to_string())).unwrap();
    assert_eq!(stats, golden["stats"]);
    drop(journal);
    std::fs::remove_dir_all(&dir).unwrap();
}
