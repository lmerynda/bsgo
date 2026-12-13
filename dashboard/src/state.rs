//! Immutable observations and a small, in-memory latest-state mailbox (`state.py`).

use crate::events::{EventBatch, EventEvidence, ObservationView, ObservedEvent};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateError(pub String);

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StateError {}

pub fn check_time(value: f64, name: &str) -> Result<(), StateError> {
    if value.is_finite() { Ok(()) } else { Err(StateError(format!("{name} must be a finite monotonic-clock timestamp"))) }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObservationContext {
    pub session_epoch: u64,
    pub layout: String,
    pub frame_size: (u32, u32),
    pub window_id: String,
    pub ownership_generation: u64,
}

impl ObservationContext {
    pub fn new(session_epoch: u64, layout: &str, frame_size: (u32, u32), window_id: &str, ownership_generation: u64)
        -> Result<Self, StateError> {
        if layout.is_empty() || window_id.is_empty() {
            return Err(StateError("invalid_observation_context".into()));
        }
        Ok(ObservationContext { session_epoch, layout: layout.into(), frame_size, window_id: window_id.into(), ownership_generation })
    }
}

/// One observed field. An invalid field holds no value.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldValue {
    pub value: Value,
    pub observed_at: f64,
    pub valid: bool,
    pub reason: Option<String>,
}

impl FieldValue {
    pub fn new(value: Value, observed_at: f64) -> Result<Self, StateError> {
        check_time(observed_at, "observed_at")?;
        Ok(FieldValue { value, observed_at, valid: true, reason: None })
    }

    pub fn invalid(observed_at: f64, reason: Option<&str>) -> Result<Self, StateError> {
        check_time(observed_at, "observed_at")?;
        Ok(FieldValue { value: Value::Null, observed_at, valid: false, reason: reason.map(str::to_string) })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub sequence: u64,
    pub session_epoch: u64,
    pub acquisition_sequence: u64,
    pub acquired_at: f64,
    pub published_at: f64,
    pub layout: String,
    pub frame_size: (u32, u32),
    pub fields: IndexMap<String, FieldValue>,
    pub healthy: bool,
    pub reason: Option<String>,
    pub window_id: String,
    pub ownership_generation: u64,
    pub capture_started_at: Option<f64>,
    pub capture_completed_at: Option<f64>,
    pub frame_produced_at: Option<f64>,
}

impl Snapshot {
    /// A healthy snapshot with the dataclass defaults; set other fields, then `validate`.
    pub fn new(sequence: u64, session_epoch: u64, acquisition_sequence: u64, acquired_at: f64, published_at: f64,
               layout: &str, frame_size: (u32, u32), fields: IndexMap<String, FieldValue>) -> Self {
        Snapshot {
            sequence, session_epoch, acquisition_sequence, acquired_at, published_at,
            layout: layout.into(), frame_size, fields, healthy: true, reason: None,
            window_id: "unknown".into(), ownership_generation: 0,
            capture_started_at: None, capture_completed_at: None, frame_produced_at: None,
        }
    }

    pub fn validate(self) -> Result<Self, StateError> {
        check_time(self.acquired_at, "acquired_at")?;
        check_time(self.published_at, "published_at")?;
        if self.window_id.is_empty() {
            return Err(StateError("window_id must be a nonempty string".into()));
        }
        for (name, value) in [("capture_started_at", self.capture_started_at),
                              ("capture_completed_at", self.capture_completed_at),
                              ("frame_produced_at", self.frame_produced_at)] {
            if let Some(v) = value {
                check_time(v, name)?;
            }
        }
        if let (Some(a), Some(b)) = (self.capture_started_at, self.capture_completed_at)
            && a > b {
            return Err(StateError("capture timestamps are out of order".into()));
        }
        Ok(self)
    }

    pub fn context(&self) -> ObservationContext {
        ObservationContext {
            session_epoch: self.session_epoch, layout: self.layout.clone(), frame_size: self.frame_size,
            window_id: self.window_id.clone(), ownership_generation: self.ownership_generation,
        }
    }
}

struct StoreInner {
    latest: Option<Arc<Snapshot>>,
    events: VecDeque<ObservedEvent>,
    watermark: u64,
}

/// Single publisher, arbitrary consumers; no work occurs while holding the lock.
pub struct SnapshotStore {
    capacity: usize,
    inner: Mutex<StoreInner>,
    changed: Condvar,
}

impl SnapshotStore {
    pub fn new(event_capacity: usize) -> Result<Self, StateError> {
        if event_capacity == 0 {
            return Err(StateError("event_capacity must be a positive integer".into()));
        }
        Ok(SnapshotStore {
            capacity: event_capacity,
            inner: Mutex::new(StoreInner { latest: None, events: VecDeque::new(), watermark: 0 }),
            changed: Condvar::new(),
        })
    }

    pub fn publish(&self, snapshot: Snapshot, events: Vec<EventEvidence>) -> Result<(), StateError> {
        if events.iter().any(|e| e.observed_at > snapshot.acquired_at) {
            return Err(StateError("event cannot be observed after its source frame".into()));
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.latest.as_ref().is_some_and(|l| snapshot.sequence <= l.sequence) {
            return Err(StateError("Snapshot sequence must strictly increase".into()));
        }
        let context = snapshot.context();
        for event in events {
            inner.watermark += 1;
            let sequence = inner.watermark;
            if inner.events.len() == self.capacity {
                inner.events.pop_front();
            }
            inner.events.push_back(ObservedEvent {
                sequence, context: context.clone(), acquisition_sequence: snapshot.acquisition_sequence,
                observed_at: event.observed_at, kind: event.kind, payload: event.payload,
            });
        }
        inner.latest = Some(Arc::new(snapshot));
        self.changed.notify_all();
        Ok(())
    }

    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        self.inner.lock().unwrap().latest.clone()
    }

    /// Observation and event watermark in one publication transaction.
    pub fn read(&self, after_event: u64) -> Result<ObservationView, StateError> {
        let inner = self.inner.lock().unwrap();
        if after_event > inner.watermark {
            return Err(StateError("event cursor is ahead of this store".into()));
        }
        let oldest = inner.events.front().map_or(inner.watermark + 1, |e| e.sequence);
        let events = inner.events.iter().filter(|e| e.sequence > after_event).cloned().collect();
        Ok(ObservationView {
            snapshot: inner.latest.clone(),
            events: EventBatch { events, next_cursor: inner.watermark, oldest_sequence: oldest, gap: after_event + 1 < oldest },
        })
    }

    pub fn wait_for_sequence(&self, after: u64, timeout: f64) -> Result<Option<Arc<Snapshot>>, StateError> {
        if !timeout.is_finite() || timeout < 0.0 {
            return Err(StateError("timeout must be finite and nonnegative".into()));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        let mut inner = self.inner.lock().unwrap();
        loop {
            if let Some(latest) = &inner.latest
                && latest.sequence > after {
                return Ok(Some(latest.clone()));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            inner = self.changed.wait_timeout(inner, deadline - now).unwrap().0;
        }
    }
}

/// `plain(...)` of the observation dataclasses: JSON objects in their field order.
impl ObservationContext {
    pub fn plain(&self) -> Value {
        serde_json::json!({"session_epoch": self.session_epoch, "layout": self.layout,
                           "frame_size": [self.frame_size.0, self.frame_size.1], "window_id": self.window_id,
                           "ownership_generation": self.ownership_generation})
    }
}

impl FieldValue {
    pub fn plain(&self) -> Value {
        serde_json::json!({"value": self.value, "observed_at": crate::pyjson::float(self.observed_at),
                           "valid": self.valid, "reason": self.reason})
    }
}

impl Snapshot {
    pub fn plain(&self) -> Value {
        let time = |t: Option<f64>| t.map_or(Value::Null, crate::pyjson::float);
        let fields: serde_json::Map<String, Value> = self.fields.iter().map(|(k, v)| (k.clone(), v.plain())).collect();
        serde_json::json!({"sequence": self.sequence, "session_epoch": self.session_epoch,
            "acquisition_sequence": self.acquisition_sequence, "acquired_at": crate::pyjson::float(self.acquired_at),
            "published_at": crate::pyjson::float(self.published_at), "layout": self.layout,
            "frame_size": [self.frame_size.0, self.frame_size.1], "fields": fields, "healthy": self.healthy,
            "reason": self.reason, "window_id": self.window_id, "ownership_generation": self.ownership_generation,
            "capture_started_at": time(self.capture_started_at), "capture_completed_at": time(self.capture_completed_at),
            "frame_produced_at": time(self.frame_produced_at)})
    }
}
