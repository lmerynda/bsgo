//! run_timing on a run with no scan passes: Python's totals of nothing are ints.

use bsgo::run_timing::timing;

#[test]
fn a_run_without_scan_passes_totals_int_zeros() {
    let run = std::env::temp_dir().join(format!("bsgo-run-timing-empty-{}", std::process::id()));
    std::fs::create_dir_all(&run).unwrap();
    let out = timing(&run).unwrap();
    let _ = std::fs::remove_dir_all(&run);
    let totals = String::from_utf8(bsgo::pyjson::api_bytes(&out["pass_totals"]).unwrap()).unwrap();
    assert_eq!(totals, r#"{"seconds": 0, "clicks": 0, "z": 0, "no_asteroid": 0, "blocked": 0}"#);
}
