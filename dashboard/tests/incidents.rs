//! Incidents: a run Wingman ended waits for a helper to claim it, and expires unclaimed.

use bsgo::incidents::{ANSWER_WITHIN, ATTACHED_FOR, Incidents};
use serde_json::json;
use std::sync::{Arc, Mutex};

struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store() -> (Incidents, Arc<Mutex<f64>>, Scratch) {
    let dir = std::env::temp_dir().join(format!("bsgo-incidents-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let now = Arc::new(Mutex::new(1_797_000_000.0));
    let clock = now.clone();
    (Incidents::new(dir.join("incidents.json"), Some(Box::new(move || *clock.lock().unwrap()))), now, Scratch(dir))
}

fn end() -> serde_json::Value {
    json!({"routine": "scan_field", "run_id": "manual-assist-ü1", "cause": "no_dense_rocks_to_move_toward", "stop": "auto"})
}

#[test]
fn no_incidents_at_first_and_no_operator() {
    let (incidents, _, _dir) = store();
    assert!(incidents.list(10).is_empty());
    assert!(incidents.next_open().is_none());
    assert!(!incidents.operator_attached());
}

#[test]
fn an_unclaimed_incident_expires_after_three_minutes() {
    let (incidents, now, _dir) = store();
    let id = incidents.open(&end())["id"].as_str().unwrap().to_string();
    assert_eq!(incidents.next_open().unwrap()["run_id"], json!("manual-assist-ü1"));
    *now.lock().unwrap() += ANSWER_WITHIN + 0.1;
    assert!(incidents.next_open().is_none());
    assert_eq!(incidents.list(10)[0]["state"], json!("expired"));
    assert_eq!(incidents.claim(&id).unwrap_err(), format!("incident {id} is expired"));
}

#[test]
fn a_claimed_incident_no_longer_expires_and_resolves_with_a_note() {
    let (incidents, now, _dir) = store();
    let id = incidents.open(&end())["id"].as_str().unwrap().to_string();
    assert_eq!(incidents.claim(&id).unwrap()["state"], json!("claimed"));
    assert!(incidents.claim(&id).is_err(), "claimed once");
    assert!(incidents.next_open().is_none(), "a claimed one is not offered again");
    *now.lock().unwrap() += ANSWER_WITHIN * 10.0;
    let done = incidents.resolve(&id, "turned the ship; scanning again").unwrap();
    assert_eq!((&done["state"], &done["note"]), (&json!("resolved"), &json!("turned the ship; scanning again")));
    assert!(incidents.resolve(&id, "again").is_err());
    assert_eq!(incidents.claim("inc-missing").unwrap_err(), "no incident inc-missing");
}

#[test]
fn the_oldest_open_incident_is_offered_first_and_only_the_last_50_are_kept() {
    let (incidents, now, _dir) = store();
    let ids: Vec<String> = (0..52).map(|_| {
        *now.lock().unwrap() += 1.0;
        incidents.open(&end())["id"].as_str().unwrap().to_string()
    }).collect();
    assert_eq!(incidents.list(100).len(), 50);
    assert_eq!(incidents.next_open().unwrap()["id"], json!(ids[2]));
}

#[test]
fn an_operator_counts_as_attached_only_while_its_waiter_polls() {
    let (incidents, now, _dir) = store();
    incidents.beat();
    assert!(incidents.operator_attached());
    *now.lock().unwrap() += ATTACHED_FOR + 1.0;
    assert!(!incidents.operator_attached());
}

#[test]
fn the_waiter_returns_the_open_incident_and_times_out_without_one() {
    let (incidents, _, _dir) = store();
    assert!(incidents.wait(Some(0.0), 0.01).is_none());
    assert!(incidents.operator_attached(), "waiting is attending");
    let opened = incidents.open(&end());
    assert_eq!(incidents.wait(Some(5.0), 0.01).unwrap()["id"], opened["id"]);
}
