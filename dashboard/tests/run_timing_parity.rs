//! run_timing.timing() on a synthetic run folder: the JSON text Python printed
//! (dashboard/parity/run_timing.py) reproduced byte for byte.

use bsgo::fixtures::golden;
use bsgo::pyjson;
use bsgo::run_timing::timing;

#[test]
fn timing_matches_python_byte_for_byte() {
    let case = golden("run_timing.json");
    let root = std::env::temp_dir().join(format!("bsgo-run-timing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let run = root.join("manual-assist-x");
    for (name, text) in case["files"].as_object().unwrap() {
        let path = run.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.as_str().unwrap()).unwrap();
    }
    let out = pyjson::dumps(&timing(&run).unwrap(), pyjson::Options { indent: Some(1), ..pyjson::DEFAULT }).unwrap();
    assert_eq!(out, case["out"].as_str().unwrap());
    let _ = std::fs::remove_dir_all(&root);
}
