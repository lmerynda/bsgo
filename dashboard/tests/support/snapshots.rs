//! support.snapshot: one fresh selected-asteroid snapshot with Python's defaults.
#![allow(dead_code)]

use bsgo::state::{FieldValue, Snapshot};
use serde_json::{Value, json};

pub const PROFILE: &str = "largehud-20261003";

#[derive(Clone)]
pub struct Shot {
    pub sequence: u64,
    pub distance: Value,
    pub speed: Value,
    pub identity: String,
    pub at: Option<f64>,
    pub view: i64,
    pub track: i64,
    pub hull: Value,
    pub hull_max: Value,
}

impl Default for Shot {
    fn default() -> Self {
        Shot { sequence: 1, distance: json!(1000), speed: json!(0), identity: "asteroid:hp:3900".into(), at: None, view: 1,
               track: 1, hull: json!(5005), hull_max: json!(5005) }
    }
}

impl Shot {
    pub fn snapshot(&self) -> Snapshot {
        let at = self.at.unwrap_or_else(bsgo::clock::monotonic);
        let mut fields = indexmap::IndexMap::new();
        for (name, value) in [("speed", self.speed.clone()), ("distance", self.distance.clone()), ("asteroid_selected", json!(true)),
                              ("target_identity", json!(self.identity)), ("target_portrait", json!(vec![3; 144])),
                              ("target_max_hp", json!(3900)), ("hull_current", self.hull.clone()), ("hull_max", self.hull_max.clone()),
                              ("view_revision", json!(self.view)), ("selection_track_id", json!(self.track))] {
            fields.insert(name.to_string(), FieldValue::new(value, at).unwrap());
        }
        let mut snapshot = Snapshot::new(self.sequence, 1, self.sequence, at, at, PROFILE, (4, 3), fields);
        snapshot.window_id = "42:17".into();
        snapshot
    }
}

pub fn snapshot() -> Snapshot {
    Shot::default().snapshot()
}
