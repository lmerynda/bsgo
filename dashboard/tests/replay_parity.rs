//! parity/replay.py's manifest replayed through the Rust ReplaySource: the same frames
//! in the same natural order, epochs, synthetic times and errors as Python.

use bsgo::replay::ReplaySource;
use bsgo::sync::Event;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[test]
fn replay_hands_out_what_python_does() {
    let path = format!("{}/tests/goldens/replay.json", env!("CARGO_MANIFEST_DIR"));
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("bsgo-replay-parity-{}", std::process::id())).join("corpus");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("manifest.json");
    std::fs::write(&manifest, golden["manifest"].to_string()).unwrap();
    let base = dir.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string();
    for case in golden["cases"].as_array().unwrap() {
        let ticks = Arc::new(Mutex::new(100.0f64));
        let clock = { let ticks = ticks.clone(); move || { let mut t = ticks.lock().unwrap(); *t += 1.0; *t } };
        let source = ReplaySource::new(&manifest, case["source_run"].as_str(), 0.05, 4, "original", Box::new(clock),
                                       case["limit"].as_u64().map(|l| l as usize), case["labeled_only"] == json!(true));
        let mut source = match source {
            Ok(source) => source,
            Err(error) => {
                assert_eq!(json!(error), case["error"]);
                continue;
            }
        };
        let (stop, mut samples) = (Event::new(), Vec::new());
        loop {
            match source.next_sample(&stop) {
                Err(error) => {
                    samples.push(json!({"error": error}));
                    break;
                }
                Ok(None) => break,
                Ok(Some(sample)) => {
                    let file = sample.path.to_string_lossy().strip_prefix(&base).unwrap().trim_start_matches('\\').replace('\\', "/");
                    samples.push(json!({"file": file, "acquisition_sequence": sample.acquisition_sequence,
                                        "session_epoch": sample.session_epoch, "layout": sample.layout, "acquired_at": sample.acquired_at,
                                        "source_id": sample.source_id, "window_id": sample.window_id}));
                }
            }
        }
        assert_eq!(Value::Array(samples), case["samples"], "{case}");
    }
    let mut source = ReplaySource::new(&manifest, None, 0.05, 1, "original", Box::new(|| 0.0), None, false).unwrap();
    let stop = Event::new();
    stop.set();
    assert_eq!(source.next_sample(&stop), Ok(None), "a set stop event hands out nothing");
    assert_eq!(ReplaySource::new(&manifest, None, -1.0, 1, "original", Box::new(|| 0.0), None, false).err().unwrap(),
               "interval must be finite and nonnegative");
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}
