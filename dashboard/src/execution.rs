//! Semantic action ownership and validation at submission AND delivery (`execution.py`).
//!
//! Deviations: the input backend, the journal and the permission check are traits/closures
//! (`InputBackend`, `Journal`, `Permission`) where Python took duck-typed objects; the
//! backend hands the executor's guard and observer an `InputRecord` (sequence, kind, key,
//! metadata). Python's RLock is a reentrant lock here too, so a backend may call the guard
//! from inside `submit` on the same thread.

use crate::events::current_field;
use crate::pyjson::float;
use crate::state::{ObservationContext, Snapshot, SnapshotStore};
use crate::tracking::SelectionTracker;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::ThreadId;

#[derive(Debug, Clone, PartialEq)]
pub struct ActionIntent {
    pub action_id: String,
    pub generation: i64,
    pub context: ObservationContext,
    pub track_id: Option<i64>,
    pub operation: String,
    pub created_at: f64,
    pub expires_at: f64,
    pub event_cursor: u64,
    pub parameters: Map<String, Value>,
}

impl ActionIntent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(action_id: &str, generation: i64, context: ObservationContext, track_id: Option<i64>, operation: &str,
               created_at: f64, expires_at: f64, event_cursor: u64, parameters: Map<String, Value>) -> Result<Self, String> {
        if action_id.is_empty() || generation < 1 || track_id.is_some_and(|t| t < 1)
            || !created_at.is_finite() || !expires_at.is_finite() || expires_at <= created_at {
            return Err("invalid_action_intent".into());
        }
        Ok(ActionIntent { action_id: action_id.into(), generation, context, track_id, operation: operation.into(),
                          created_at, expires_at, event_cursor, parameters })
    }

    pub fn plain(&self) -> Value {
        json!({"action_id": self.action_id, "generation": self.generation, "context": self.context.plain(),
               "track_id": self.track_id, "operation": self.operation, "created_at": float(self.created_at),
               "expires_at": float(self.expires_at), "event_cursor": self.event_cursor, "parameters": self.parameters})
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionStatus {
    pub action_id: String,
    pub state: String,
    pub at: f64,
    pub reason: String,
    pub request_sequences: Vec<u64>,
}

impl ActionStatus {
    pub fn plain(&self) -> Value {
        json!({"action_id": self.action_id, "state": self.state, "at": float(self.at), "reason": self.reason,
               "request_sequences": self.request_sequences})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub key: String,
    pub hold: bool,
    pub synthetic_only: bool,
}

impl Binding {
    pub fn new(key: &str) -> Self {
        Binding { key: key.into(), hold: false, synthetic_only: false }
    }
}

pub type Bindings = IndexMap<String, Binding>;

pub fn default_bindings() -> Bindings {
    IndexMap::from([("maximum_throttle".to_string(), Binding::new("PageUp")), ("idle_throttle".to_string(), Binding::new("PageDown"))])
}

pub fn synthetic_bindings() -> Bindings {
    let mut bindings = default_bindings();
    bindings.insert("scan".into(), Binding { key: "S".into(), hold: false, synthetic_only: true });
    bindings.insert("start_mining".into(), Binding { key: "M".into(), hold: true, synthetic_only: true });
    bindings
}

/// What the backend hands the guard and the delivery observer.
#[derive(Debug, Clone, PartialEq)]
pub struct InputRecord {
    pub sequence: u64,
    pub kind: String,
    pub key: Option<String>,
    pub metadata: Map<String, Value>,
}

pub type Guard = Box<dyn Fn(&InputRecord) -> bool + Send + Sync>;
pub type Observer = Box<dyn Fn(&InputRecord, &str) + Send + Sync>;

/// The input backend an executor owns (Python's RecordingInputBackend surface).
pub trait InputBackend: Send + Sync {
    fn session_id(&self) -> String;
    fn layout_id(&self) -> String;
    fn canceled(&self) -> bool;
    fn set_delivery_contract(&self, guard: Guard, observer: Observer) -> Result<(), String>;
    /// Request a held key; the error text is the rejection reason.
    fn key_down(&self, key: &str, reason: &str, metadata: Map<String, Value>, expected_session: &str, expected_layout: &str)
        -> Result<Vec<InputRecord>, String>;
    /// Request a press (down and up).
    fn press_key(&self, key: &str, reason: &str, metadata: Map<String, Value>, expected_session: &str, expected_layout: &str)
        -> Result<Vec<InputRecord>, String>;
    fn cancel(&self, reason: &str);
}

/// A nonblocking event sink (TraceJournal).
pub trait Journal: Send + Sync {
    fn submit(&self, event: Value) -> bool;
}

pub type Permission = Box<dyn Fn(&ActionIntent, &Snapshot, f64) -> Option<String> + Send + Sync>;

/// Python's RLock around a RefCell: the owning thread may re-enter.
struct Reentrant<T> {
    owner: Mutex<(Option<ThreadId>, usize)>,
    released: Condvar,
    data: RefCell<T>,
}

// SAFETY: `data` is only reached through `Held`, which exists only on the thread that owns
// the lock; other threads wait in `lock` until the count drops to zero.
unsafe impl<T: Send> Sync for Reentrant<T> {}

struct Held<'a, T>(&'a Reentrant<T>);

impl<T> Reentrant<T> {
    fn new(data: T) -> Self {
        Reentrant { owner: Mutex::new((None, 0)), released: Condvar::new(), data: RefCell::new(data) }
    }

    fn lock(&self) -> Held<'_, T> {
        let me = std::thread::current().id();
        let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        while owner.1 > 0 && owner.0 != Some(me) {
            owner = self.released.wait(owner).unwrap_or_else(|e| e.into_inner());
        }
        *owner = (Some(me), owner.1 + 1);
        Held(self)
    }
}

impl<T> Held<'_, T> {
    fn get(&self) -> &RefCell<T> {
        &self.0.data
    }
}

impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        let mut owner = self.0.owner.lock().unwrap_or_else(|e| e.into_inner());
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.0.released.notify_all();
        }
    }
}

struct Inner {
    generation: i64,
    session: String,
    layout: String,
    history: VecDeque<Value>,
    history_total: u64,
    journal_dropped: u64,
    intents: IndexMap<String, ActionIntent>,
    statuses: IndexMap<String, ActionStatus>,
    delivered_down: HashSet<String>,
    delivered_records: HashSet<u64>,
}

pub struct InputExecutor {
    pub store: Arc<SnapshotStore>,
    pub backend: Arc<dyn InputBackend>,
    pub tracker: Arc<Mutex<SelectionTracker>>,
    pub clock: Box<dyn Fn() -> f64 + Send + Sync>,
    pub bindings: Bindings,
    pub capacity: usize,
    pub permission: Option<Permission>,
    pub require_owned: bool,
    pub journal: Option<Arc<dyn Journal>>,
    history_capacity: usize,
    lock: Reentrant<Inner>,
}

/// `type(x) in (int, float) and isfinite(x)`.
fn finite(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

impl InputExecutor {
    /// Python's keyword defaults: `bindings` DEFAULT_BINDINGS, capacity 256, history 1024.
    #[allow(clippy::too_many_arguments)]
    pub fn new(store: Arc<SnapshotStore>, backend: Arc<dyn InputBackend>, tracker: Arc<Mutex<SelectionTracker>>,
               clock: Box<dyn Fn() -> f64 + Send + Sync>, bindings: Option<Bindings>, capacity: usize,
               permission: Option<Permission>, journal: Option<Arc<dyn Journal>>, history_capacity: usize,
               require_owned: bool) -> Result<Arc<Self>, String> {
        if capacity < 1 {
            return Err("executor_capacity".into());
        }
        if history_capacity < 1 {
            return Err("history_capacity".into());
        }
        let inner = Inner {
            generation: 1, session: backend.session_id(), layout: backend.layout_id(), history: VecDeque::new(),
            history_total: 0, journal_dropped: 0, intents: IndexMap::new(), statuses: IndexMap::new(),
            delivered_down: HashSet::new(), delivered_records: HashSet::new(),
        };
        let executor = Arc::new(InputExecutor {
            store, backend: backend.clone(), tracker, clock, bindings: bindings.unwrap_or_else(default_bindings), capacity,
            permission, require_owned, journal, history_capacity, lock: Reentrant::new(inner),
        });
        let (guard, observer): (Weak<Self>, Weak<Self>) = (Arc::downgrade(&executor), Arc::downgrade(&executor));
        backend.set_delivery_contract(
            Box::new(move |record| guard.upgrade().is_some_and(|e| e.guard(record))),
            Box::new(move |record, outcome| if let Some(e) = observer.upgrade() { e.delivered(record, outcome) }))?;
        Ok(executor)
    }

    pub fn generation(&self) -> i64 {
        self.lock.lock().get().borrow().generation
    }

    pub fn statuses(&self) -> Vec<ActionStatus> {
        self.lock.lock().get().borrow().statuses.values().cloned().collect()
    }

    pub fn history(&self) -> Vec<Value> {
        self.lock.lock().get().borrow().history.iter().cloned().collect()
    }

    pub fn telemetry_stats(&self) -> Value {
        let held = self.lock.lock();
        let inner = held.get().borrow();
        json!({"history_total": inner.history_total, "history_retained": inner.history.len(),
               "history_evicted": inner.history_total - inner.history.len() as u64, "journal_dropped": inner.journal_dropped})
    }

    fn record(&self, inner: &RefCell<Inner>, kind: &str, data: Vec<(&str, Value)>) {
        let snapshot = self.store.latest();
        let mut record = Map::new();
        record.insert("kind".into(), json!(kind));
        record.insert("at".into(), float((self.clock)()));
        for (key, value) in data {
            record.insert(key.into(), value);
        }
        record.insert("observation_sequence".into(), json!(snapshot.as_ref().map(|s| s.sequence)));
        record.insert("acquisition_sequence".into(), json!(snapshot.as_ref().map(|s| s.acquisition_sequence)));
        record.insert("context".into(), snapshot.as_ref().map_or(Value::Null, |s| s.context().plain()));
        let record = Value::Object(record);
        {
            let mut inner = inner.borrow_mut();
            if inner.history.len() == self.history_capacity {
                inner.history.pop_front();
            }
            inner.history.push_back(record.clone());
            inner.history_total += 1;
        }
        if let Some(journal) = &self.journal
            && !journal.submit(json!({"event": "action_lifecycle", "record": record})) {
            inner.borrow_mut().journal_dropped += 1;
        }
    }

    fn rejection(&self, inner: &RefCell<Inner>, intent: &ActionIntent, reason: &str) -> ActionStatus {
        let result = ActionStatus { action_id: intent.action_id.clone(), state: "rejected".into(), at: (self.clock)(),
                                    reason: reason.into(), request_sequences: Vec::new() };
        self.record(inner, "submission_rejected", vec![("intent", intent.plain()), ("status", result.plain())]);
        result
    }

    fn status(&self, inner: &RefCell<Inner>, intent: &ActionIntent, state: &str, reason: &str, sequences: Vec<u64>) -> ActionStatus {
        let result = ActionStatus { action_id: intent.action_id.clone(), state: state.into(), at: (self.clock)(),
                                    reason: reason.into(), request_sequences: sequences };
        inner.borrow_mut().statuses.insert(intent.action_id.clone(), result.clone());
        self.record(inner, "status", vec![("status", result.plain())]);
        result
    }

    /// None when the intent may proceed, else (state, reason).
    fn validate(&self, inner: &RefCell<Inner>, intent: &ActionIntent) -> Option<(&'static str, String)> {
        let now = (self.clock)();
        let reject = |reason: &str| Some(("rejected", reason.to_string()));
        if !(intent.created_at <= now && now < intent.expires_at) {
            return Some(("expired", "action_expired".into()));
        }
        if intent.generation != inner.borrow().generation || self.backend.canceled() {
            return Some(("cancelled", "execution_generation_changed".into()));
        }
        let Ok(view) = self.store.read(intent.event_cursor) else { return reject("invalid_event_cursor") };
        let Some(snapshot) = view.snapshot.as_deref() else { return reject("context_changed") };
        if snapshot.context() != intent.context {
            return reject("context_changed");
        }
        // Even a valid selection cannot authorize motion from stale speed.
        let mut speed: Option<Value> = None;
        let checked = (|| -> Result<Option<String>, String> {
            let value = current_field(Some(snapshot), "speed", now, 2.0)?.clone();
            speed = Some(value.clone());
            if !finite(&value).is_some_and(|s| s >= 0.0) {
                return Ok(Some("invalid_speed".into()));
            }
            if current_field(Some(snapshot), "owned", now, 2.0)? != &Value::Bool(true) && snapshot.fields.contains_key("owned") {
                return Ok(Some("ownership_lost".into()));
            }
            Ok(None)
        })();
        match checked {
            Ok(Some(reason)) => return reject(&reason),
            Ok(None) => {}
            // Legacy snapshots do not carry explicit ownership; backend guards still apply.
            Err(error) if self.require_owned || snapshot.fields.contains_key("owned") || error != "field_unavailable:owned" => {
                return reject(&error);
            }
            Err(_) => {}
        }
        if let Some(track_id) = intent.track_id {
            let track = self.tracker.lock().unwrap_or_else(|e| e.into_inner()).track.clone();
            let Some(track) = track.filter(|t| t.continuity == "confirmed" && t.track_id as i64 == track_id
                && t.context == intent.context && !view.events.gap) else { return reject("selection_dependency_changed") };
            let evidence = (|| -> Result<Option<&'static str>, String> {
                if current_field(Some(snapshot), "asteroid_selected", now, 2.0)? != &Value::Bool(true) {
                    return Ok(Some("selection_lost"));
                }
                let identity = current_field(Some(snapshot), "target_identity", now, 2.0)?;
                let cells = current_field(Some(snapshot), "target_portrait", now, 2.0)?;
                // Python's `or` chain, in its order: a non-number cell is a TypeError there.
                if identity.as_str() != Some(track.signature.as_str()) {
                    return Ok(Some("selection_dependency_changed"));
                }
                let Some(cells) = cells.as_array().filter(|a| a.len() == 144) else { return Ok(Some("selection_dependency_changed")) };
                let cells: Vec<f64> = cells.iter().map(|v| v.as_f64().ok_or_else(|| "TypeError".to_string())).collect::<Result<_, _>>()?;
                let difference = track.portrait.iter().zip(&cells).map(|(a, b)| (*a as f64 - b).abs()).sum::<f64>() / 144.0;
                if difference > 0.75 {
                    return Ok(Some("selection_dependency_changed"));
                }
                if snapshot.fields.contains_key("selection_revision")
                    && *current_field(Some(snapshot), "selection_revision", now, 2.0)? != json!(track.selection_revision) {
                    return Ok(Some("selection_dependency_changed"));
                }
                Ok(None)
            })();
            match evidence {
                Ok(Some(reason)) => return reject(reason),
                Ok(None) => {}
                Err(_) => return reject("selection_evidence_unavailable"),
            }
            if view.events.events.iter().any(|e| e.context == intent.context
                && (e.kind == "selected_target_disappeared" || e.kind == "selection_changed")) {
                return reject("selection_continuity_broken");
            }
        }
        let Some(binding) = self.bindings.get(&intent.operation) else { return reject("missing_binding") };
        if binding.synthetic_only && !snapshot.window_id.starts_with("synthetic:") {
            return reject("synthetic_binding_on_other_surface");
        }
        let stopped = speed.as_ref().and_then(Value::as_f64) == Some(0.0);
        if (intent.operation == "scan" || intent.operation == "start_mining") && !stopped {
            return reject(if intent.operation == "start_mining" { "mining_requires_stop" } else { "scan_requires_stop" });
        }
        if intent.operation == "maximum_throttle" {
            if !stopped {
                return reject("approach_requires_stop");
            }
            match current_field(Some(snapshot), "distance", now, 2.0) {
                Err(error) => return reject(&error),
                Ok(distance) => {
                    let Some(distance) = finite(distance).filter(|d| *d >= 0.0) else { return reject("invalid_distance") };
                    let minimum = intent.parameters.get("minimum_distance").cloned().unwrap_or(json!(0));
                    if !finite(&minimum).is_some_and(|m| distance >= m) {
                        return reject("approach_start_distance_changed");
                    }
                }
            }
        }
        if let Some(permission) = &self.permission
            && let Some(reason) = permission(intent, snapshot, now).filter(|r| !r.is_empty()) {
            return reject(&reason);
        }
        None
    }

    pub fn submit(&self, intent: &ActionIntent) -> ActionStatus {
        let held = self.lock.lock();
        let inner = held.get();
        let existing = inner.borrow().statuses.get(&intent.action_id).cloned();
        if let Some(status) = existing {
            if inner.borrow().intents.get(&intent.action_id) != Some(intent) {
                return self.rejection(inner, intent, "action_id_collision");
            }
            return status;
        }
        if !intent.action_id.starts_with(&format!("{}:", intent.generation)) {
            return self.rejection(inner, intent, "action_generation_prefix");
        }
        // One mission has a small bounded number of actions. Fail closed before a lifecycle
        // can lose the evidence needed to deduplicate.
        if inner.borrow().intents.len() >= self.capacity {
            return self.rejection(inner, intent, "action_capacity");
        }
        inner.borrow_mut().intents.insert(intent.action_id.clone(), intent.clone());
        self.record(inner, "intent", vec![("intent", intent.plain())]);
        if let Some((state, reason)) = self.validate(inner, intent) {
            return self.status(inner, intent, state, &reason, Vec::new());
        }
        let binding = self.bindings[&intent.operation].clone();
        let metadata = json!({"action_id": intent.action_id, "generation": intent.generation,
                              "operation": intent.operation, "expires_at": float(intent.expires_at)});
        let (session, layout) = { let i = inner.borrow(); (i.session.clone(), i.layout.clone()) };
        let metadata = metadata.as_object().unwrap().clone();
        let requested = if binding.hold {
            self.backend.key_down(&binding.key, &intent.operation, metadata, &session, &layout)
        } else {
            self.backend.press_key(&binding.key, &intent.operation, metadata, &session, &layout)
        };
        match requested {
            Ok(records) => self.status(inner, intent, "requested", "recorded_request", records.iter().map(|r| r.sequence).collect()),
            Err(error) => self.status(inner, intent, "rejected", &error, Vec::new()),
        }
    }

    /// The backend's check right before delivering a record.
    pub fn guard(&self, record: &InputRecord) -> bool {
        let held = self.lock.lock();
        let inner = held.get();
        let Some(action_id) = record.metadata.get("action_id").and_then(Value::as_str).map(str::to_string) else { return false };
        let (intent, status) = {
            let i = inner.borrow();
            (i.intents.get(&action_id).cloned(), i.statuses.get(&action_id).cloned())
        };
        let Some(intent) = intent else { return false };
        let binding = self.bindings.get(&intent.operation);
        let delivered = inner.borrow().delivered_records.contains(&record.sequence);
        let Some(status) = status.filter(|s| s.request_sequences.contains(&record.sequence)) else { return false };
        if delivered || binding.is_none_or(|b| record.key.as_deref() != Some(b.key.as_str()))
            || (record.kind != "key_down" && record.kind != "key_up") {
            return false;
        }
        // Expiring a press between down and up must never leave a held key.
        if record.kind == "key_up" && inner.borrow().delivered_down.contains(&action_id) {
            return true;
        }
        if let Some((state, reason)) = self.validate(inner, &intent) {
            self.status(inner, &intent, state, &reason, status.request_sequences);
            return false;
        }
        true
    }

    /// The backend's report of what happened to a record.
    pub fn delivered(&self, record: &InputRecord, outcome: &str) {
        let held = self.lock.lock();
        let inner = held.get();
        let Some(action_id) = record.metadata.get("action_id").and_then(Value::as_str).map(str::to_string) else { return };
        let Some(intent) = inner.borrow().intents.get(&action_id).cloned() else { return };
        self.record(inner, "delivery", vec![("action_id", json!(action_id)), ("request_sequence", json!(record.sequence)),
                                            ("input_kind", json!(record.kind)), ("outcome", json!(outcome))]);
        let status = inner.borrow().statuses[&action_id].clone();
        if outcome == "injected" || outcome == "received" {
            inner.borrow_mut().delivered_records.insert(record.sequence);
            if record.kind == "key_down" {
                inner.borrow_mut().delivered_down.insert(action_id.clone());
                self.status(inner, &intent, "dispatched", outcome, status.request_sequences);
            } else if record.kind == "key_up" {
                inner.borrow_mut().delivered_down.remove(&action_id);
            }
        } else if record.kind != "key_up" && status.state == "requested" {
            self.status(inner, &intent, "rejected", outcome, status.request_sequences);
        }
    }

    pub fn cancel(&self, reason: &str) {
        let held = self.lock.lock();
        let inner = held.get();
        inner.borrow_mut().generation += 1;
        let intents: Vec<ActionIntent> = inner.borrow().intents.values().cloned().collect();
        for intent in intents {
            let status = inner.borrow().statuses.get(&intent.action_id).cloned();
            if let Some(status) = status.filter(|s| s.state == "requested") {
                self.status(inner, &intent, "cancelled", reason, status.request_sequences);
            }
        }
        self.backend.cancel(reason);
    }

    /// Caller first drains cleanup and establishes a new backend session.
    pub fn new_generation(&self) -> Result<(), String> {
        let held = self.lock.lock();
        if self.backend.canceled() {
            return Err("backend_still_cancelled".into());
        }
        let mut inner = held.get().borrow_mut();
        inner.generation += 1;
        inner.session = self.backend.session_id();
        inner.layout = self.backend.layout_id();
        // A generation prefix is mandatory in routine action IDs. Dropping histories here
        // keeps resume memory bounded without allowing replay.
        inner.intents.clear();
        inner.statuses.clear();
        inner.delivered_down.clear();
        inner.delivered_records.clear();
        Ok(())
    }
}
