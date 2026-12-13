//! Bounded, recording-only input requests for an offline receiver (`input.py`).
//!
//! This module never calls an operating-system input API. A record proves that a
//! request was recorded; only the separate receiver can report a simulated effect.
//!
//! Deviations from Python, all forced by static types: keyword `**context` is the
//! `Context` struct (so "unsupported context arguments" cannot occur); keys, buttons,
//! coordinates and metadata values are typed, so Python's `type(x) is int` checks are
//! the compiler's; the clock returns `f64` and "raises" by returning a nonfinite value;
//! the delivery guard returns `bool` (a Python guard that raised counted as `False`).

use crate::pyjson::{self, str_repr};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    /// `InputRejected`: the request was rejected and the session was canceled.
    Rejected(String),
    /// `InputOverflow` (a subclass of `InputRejected`): the receiver backlog is full.
    Overflow(String),
}

impl InputError {
    pub fn message(&self) -> &str {
        match self {
            InputError::Rejected(m) | InputError::Overflow(m) => m,
        }
    }
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for InputError {}

/// Python's `ValueError` from constructors and argument checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueError(pub String);

impl std::fmt::Display for ValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValueError {}

fn rejected(message: impl Into<String>) -> InputError {
    InputError::Rejected(message.into())
}

pub const KEYS: [&str; 66] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V",
    "W", "X", "Y", "Z", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9",
    "Space", "Enter", "Escape", "Tab", "Backspace", "Delete", "Insert",
    "Home", "End", "PageUp", "PageDown", "Left", "Right", "Up", "Down",
    "Shift", "Control", "Alt",
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];
const BUTTONS: [&str; 3] = ["left", "right", "middle"];

/// `str.casefold()` for the inputs that matter here: every key name is ASCII, and the
/// only non-ASCII characters whose case fold reaches an ASCII letter are the long s
/// (folds to `s`) and the Kelvin sign (lowercases to `k`).
fn casefold(text: &str) -> String {
    text.to_lowercase().replace('\u{17f}', "s")
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// An immutable JSON scalar in request metadata.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Scalar {
    fn truthy(&self) -> bool {
        match self {
            Scalar::None => false,
            Scalar::Bool(b) => *b,
            Scalar::Int(i) => *i != 0,
            Scalar::Float(f) => *f != 0.,
            Scalar::Str(s) => !s.is_empty(),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Scalar::None => Value::Null,
            Scalar::Bool(b) => Value::Bool(*b),
            Scalar::Int(i) => json!(i),
            Scalar::Float(f) => pyjson::float(*f),
            Scalar::Str(s) => Value::String(s.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionRecord {
    pub sequence: u64,
    pub at: f64,
    pub kind: String,
    pub session_id: String,
    pub layout_id: String,
    pub coordinate_space: String,
    pub key: Option<String>,
    pub button: Option<String>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub wheel_steps: Option<i64>,
    pub reason: String,
    pub metadata: Vec<(String, Scalar)>,
    pub evidence: String,
}

impl ActionRecord {
    /// `dict(record.metadata).get(name)` (the last entry of a name wins).
    pub fn meta(&self, name: &str) -> Option<&Scalar> {
        self.metadata.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// `dict(record.metadata).get("cleanup") is True`.
    pub fn is_cleanup(&self) -> bool {
        self.meta("cleanup") == Some(&Scalar::Bool(true))
    }

    /// `dataclasses.asdict(record)`.
    pub fn to_value(&self) -> Value {
        let opt_str = |v: &Option<String>| v.clone().map(Value::String).unwrap_or(Value::Null);
        let opt_int = |v: &Option<i64>| v.map(|i| json!(i)).unwrap_or(Value::Null);
        let mut map = Map::new();
        map.insert("sequence".into(), json!(self.sequence));
        map.insert("at".into(), pyjson::float(self.at));
        map.insert("kind".into(), json!(self.kind));
        map.insert("session_id".into(), json!(self.session_id));
        map.insert("layout_id".into(), json!(self.layout_id));
        map.insert("coordinate_space".into(), json!(self.coordinate_space));
        map.insert("key".into(), opt_str(&self.key));
        map.insert("button".into(), opt_str(&self.button));
        map.insert("x".into(), opt_int(&self.x));
        map.insert("y".into(), opt_int(&self.y));
        map.insert("wheel_steps".into(), opt_int(&self.wheel_steps));
        map.insert("reason".into(), json!(self.reason));
        map.insert("metadata".into(), Value::Array(self.metadata.iter()
            .map(|(n, v)| Value::Array(vec![json!(n), v.to_value()])).collect()));
        map.insert("evidence".into(), json!(self.evidence));
        Value::Object(map)
    }
}

/// A nonblocking event sink. `Ok(true)` is a submitted event; anything else
/// (`Ok(false)` or an error) is a telemetry gap, never a control failure.
pub trait Journal: Send + Sync {
    fn submit(&self, event: Value) -> Result<bool, String>;
}

pub type DeliveryGuard = Arc<dyn Fn(&ActionRecord) -> bool + Send + Sync>;
pub type DeliveryObserver = Arc<dyn Fn(&ActionRecord, &str) + Send + Sync>;
pub type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

/// Keyword arguments every input request accepts.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub reason: String,
    pub metadata: IndexMap<String, Scalar>,
    pub expected_session: Option<String>,
    pub expected_layout: Option<String>,
}

pub struct BackendOptions {
    pub session_id: String,
    pub layout_id: String,
    pub width: i64,
    pub height: i64,
    pub queue_capacity: i64,
    pub record_capacity: i64,
    pub clock: Clock,
    pub journal: Option<Arc<dyn Journal>>,
}

impl Default for BackendOptions {
    fn default() -> Self {
        BackendOptions {
            session_id: "offline-session".into(), layout_id: "2560x1440".into(), width: 2560, height: 1440,
            queue_capacity: 256, record_capacity: 64000, clock: Box::new(crate::clock::monotonic), journal: None,
        }
    }
}

struct Spec {
    kind: &'static str,
    key: Option<String>,
    button: Option<String>,
    x: Option<i64>,
    y: Option<i64>,
    wheel_steps: Option<i64>,
}

impl Spec {
    fn key(kind: &'static str, key: &str) -> Spec {
        Spec { kind, key: Some(key.into()), button: None, x: None, y: None, wheel_steps: None }
    }

    fn point(kind: &'static str, x: i64, y: i64) -> Spec {
        Spec { kind, key: None, button: None, x: Some(x), y: Some(y), wheel_steps: None }
    }
}

struct Inner {
    session_id: String,
    layout_id: String,
    journal_pending: VecDeque<Value>,
    submit_failures: u64,
    logging_gaps: u64,
    queue: VecDeque<ActionRecord>,
    records: VecDeque<ActionRecord>,
    held: BTreeSet<String>,
    dequeued_held: BTreeSet<String>,
    discarded_sequences: BTreeSet<u64>,
    dequeued_sequences: BTreeSet<u64>,
    cleanup_stop: Option<(ActionRecord, ActionRecord)>,
    sequence: u64,
    total_records: u64,
    canceled: bool,
    cancel_reason: Option<String>,
    delivery_guard: Option<DeliveryGuard>,
    delivery_observer: Option<DeliveryObserver>,
    outer_gates: Vec<(DeliveryGuard, DeliveryObserver)>,
}

impl Inner {
    fn retains_sequence(&self, sequence: u64) -> bool {
        match (self.records.front(), self.records.back()) {
            (Some(first), Some(last)) => first.sequence <= sequence && sequence <= last.sequence,
            _ => false,
        }
    }
}

/// Serialize requests with rolling recent history and a bounded receiver queue.
///
/// `record_capacity` retains that many recent requests in memory; evicting old
/// history never cancels a session. The independent receiver queue still limits
/// pending ordinary requests and reserves one release per supported key plus a
/// two-record PageDown cleanup stop. Sequence numbers are lifetime monotonic.
///
/// Cancellation discards pending ordinary receiver requests, retains history,
/// and records releases for requested or dequeued holds. A new session requires an
/// empty queue and no outstanding dequeued holds.
pub struct RecordingInputBackend {
    inner: Mutex<Inner>,
    changed: Condvar,
    width: i64,
    height: i64,
    queue_capacity: usize,
    record_capacity: usize,
    clock: Clock,
    journal: Option<Arc<dyn Journal>>,
    journal_flush: Mutex<()>,
    journal_pending_capacity: usize,
}

fn validate_identifier(value: &str, name: &str) -> Result<(), ValueError> {
    if value.trim().is_empty() || value.chars().count() > 128 {
        return Err(ValueError(format!("{name} must be a nonempty string of at most 128 characters")));
    }
    Ok(())
}

impl RecordingInputBackend {
    pub const SUPPORTED_KEYS: [&'static str; 66] = KEYS;

    pub fn new(options: BackendOptions) -> Result<Self, ValueError> {
        validate_identifier(&options.session_id, "session_id")?;
        validate_identifier(&options.layout_id, "layout_id")?;
        for (name, value) in [("width", options.width), ("height", options.height),
                              ("queue_capacity", options.queue_capacity),
                              ("record_capacity", options.record_capacity)] {
            if value <= 0 {
                return Err(ValueError(format!("{name} must be a positive integer")));
            }
        }
        let queue_capacity = options.queue_capacity as usize;
        Ok(RecordingInputBackend {
            inner: Mutex::new(Inner {
                session_id: options.session_id, layout_id: options.layout_id,
                journal_pending: VecDeque::new(), submit_failures: 0, logging_gaps: 0,
                queue: VecDeque::new(), records: VecDeque::new(), held: BTreeSet::new(),
                dequeued_held: BTreeSet::new(), discarded_sequences: BTreeSet::new(),
                dequeued_sequences: BTreeSet::new(), cleanup_stop: None, sequence: 0, total_records: 0,
                canceled: false, cancel_reason: None, delivery_guard: None, delivery_observer: None, outer_gates: Vec::new(),
            }),
            changed: Condvar::new(),
            width: options.width, height: options.height,
            queue_capacity, record_capacity: options.record_capacity as usize,
            clock: options.clock, journal: options.journal,
            journal_flush: Mutex::new(()),
            journal_pending_capacity: queue_capacity + KEYS.len() + 32,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hold the action lock for `body`, then submit staged journal events outside it.
    fn transaction<R>(&self, body: impl FnOnce(&mut Inner) -> R) -> R {
        let result = {
            let mut inner = self.lock();
            body(&mut inner)
        };
        self.flush_journal();
        result
    }

    /// One executor owns nonblocking validation and delivery feedback. Callbacks run
    /// outside the queue lock.
    pub fn set_delivery_contract(&self, guard: DeliveryGuard, observer: Option<DeliveryObserver>) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.delivery_guard.is_some() {
            return Err("input executor already owns this backend".into());
        }
        inner.delivery_guard = Some(guard);
        inner.delivery_observer = observer;
        Ok(())
    }

    pub fn delivery_allowed(&self, record: &ActionRecord) -> bool {
        let cleanup = record.is_cleanup();
        let (guard, canceled, gates) = {
            let inner = self.lock();
            (inner.delivery_guard.clone(), inner.canceled, inner.outer_gates.clone())
        };
        if cleanup {
            return true;
        }
        if !gates.iter().all(|(gate, _)| gate(record)) {
            return false;
        }
        if canceled {
            return false;
        }
        match guard {
            None => true,
            Some(guard) => guard(record),
        }
    }

    pub fn report_delivery(&self, record: &ActionRecord, outcome: &str) {
        let (observer, gates) = {
            let inner = self.lock();
            (inner.delivery_observer.clone(), inner.outer_gates.clone())
        };
        if let Some(observer) = observer {
            observer(record, outcome);
        }
        for (_, on_delivery) in gates {
            on_delivery(record, outcome);
        }
    }

    /// manual_routines' `DeliveryGatedBackend`: keep the run's own delivery contract and
    /// additionally require `gate` for every record but a reserved cleanup stop/release; report
    /// each delivery to `on_delivery` after the contract's own observer. Python wrapped the
    /// backend handed to the dispatcher; the dispatchers here take the backend itself.
    pub fn add_delivery_gate(&self, gate: DeliveryGuard, on_delivery: DeliveryObserver) {
        self.lock().outer_gates.push((gate, on_delivery));
    }

    fn stage_journal(&self, inner: &mut Inner, event: Value) {
        if self.journal.is_none() {
            return;
        }
        if inner.journal_pending.len() >= self.journal_pending_capacity {
            inner.logging_gaps += 1;
            return;
        }
        inner.journal_pending.push_back(event);
    }

    /// Submit staged events; the sink owns disk writing and shutdown flushing. A
    /// concurrent submitter never holds up another input operation.
    pub fn flush_journal(&self) {
        let Some(journal) = &self.journal else { return };
        let Ok(_flushing) = self.journal_flush.try_lock() else { return };
        let mut remaining = self.journal_pending_capacity;
        while remaining > 0 {
            let batch: Vec<Value> = {
                let mut inner = self.lock();
                let count = remaining.min(inner.journal_pending.len());
                inner.journal_pending.drain(..count).collect()
            };
            if batch.is_empty() {
                break;
            }
            remaining -= batch.len();
            for event in batch {
                if journal.submit(event) != Ok(true) {
                    let mut inner = self.lock();
                    inner.submit_failures += 1;
                    inner.logging_gaps += 1;
                }
            }
        }
    }

    fn remember_record(&self, inner: &mut Inner, record: ActionRecord) {
        if inner.records.len() == self.record_capacity
            && let Some(evicted) = inner.records.pop_front() {
            inner.discarded_sequences.remove(&evicted.sequence);
            inner.dequeued_sequences.remove(&evicted.sequence);
        }
        inner.records.push_back(record);
    }

    fn history_stats_locked(&self, inner: &Inner) -> Value {
        json!({
            "total_records": inner.total_records,
            "retained_records": inner.records.len(),
            "evicted_records": inner.total_records - inner.records.len() as u64,
            "first_retained_sequence": inner.records.front().map(|r| r.sequence),
            "last_retained_sequence": inner.records.back().map(|r| r.sequence),
            "journal_configured": self.journal.is_some(),
            "submit_failures": inner.submit_failures,
            "logging_gaps": inner.logging_gaps,
            "pending_journal_events": inner.journal_pending.len(),
        })
    }

    /// Fresh scalar snapshot; lifetime totals survive clearing recent history.
    pub fn history_stats(&self) -> Value {
        let inner = self.lock();
        self.history_stats_locked(&inner)
    }

    pub fn pending_requests(&self) -> usize {
        self.lock().queue.len()
    }

    pub fn width(&self) -> i64 {
        self.width
    }

    pub fn height(&self) -> i64 {
        self.height
    }

    pub fn queue_capacity(&self) -> usize {
        self.queue_capacity
    }

    pub fn record_capacity(&self) -> usize {
        self.record_capacity
    }

    pub fn session_id(&self) -> String {
        self.lock().session_id.clone()
    }

    pub fn layout_id(&self) -> String {
        self.lock().layout_id.clone()
    }

    pub fn canceled(&self) -> bool {
        self.lock().canceled
    }

    pub fn cancel_reason(&self) -> Option<String> {
        self.lock().cancel_reason.clone()
    }

    pub fn held_keys(&self) -> Vec<String> {
        self.lock().held.iter().cloned().collect()
    }

    /// Retained recent requests removed before the receiver could dequeue them.
    pub fn discarded_sequences(&self) -> Vec<u64> {
        self.lock().discarded_sequences.iter().copied().collect()
    }

    fn check_context(inner: &Inner, expected_session: &Option<String>, expected_layout: &Option<String>)
        -> Result<(), InputError> {
        if inner.canceled {
            return Err(rejected(format!("session canceled: {}",
                inner.cancel_reason.as_deref().map_or("None".to_string(), str::to_string))));
        }
        if expected_session.as_ref().is_some_and(|s| *s != inner.session_id) {
            return Err(rejected("session mismatch"));
        }
        if expected_layout.as_ref().is_some_and(|l| *l != inner.layout_id) {
            return Err(rejected("layout mismatch"));
        }
        Ok(())
    }

    fn freeze_metadata(metadata: &IndexMap<String, Scalar>) -> Result<Vec<(String, Scalar)>, InputError> {
        let mut items = Vec::new();
        for (name, value) in metadata {
            if name.chars().count() > 128 {
                return Err(rejected("metadata names must be bounded strings"));
            }
            if let Scalar::Str(text) = value
                && text.chars().count() > 512 {
                return Err(rejected("metadata strings exceed 512 characters"));
            }
            if let Scalar::Float(number) = value
                && !number.is_finite() {
                return Err(rejected("metadata numbers must be finite"));
            }
            items.push((name.clone(), value.clone()));
        }
        if items.len() > 32 {
            return Err(rejected("metadata exceeds 32 fields"));
        }
        items.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(items)
    }

    /// One timestamp and one lock span make a key press an indivisible pair. Emergency
    /// releases survive a broken clock but annotate the fallback.
    fn append(&self, inner: &mut Inner, specs: Vec<Spec>, reason: &str, mut metadata: Vec<(String, Scalar)>,
              cleanup: bool) -> Result<Vec<ActionRecord>, InputError> {
        let mut at = (self.clock)();
        if !at.is_finite() {
            if !cleanup {
                return Err(rejected("clock returned an invalid timestamp"));
            }
            at = crate::clock::monotonic();
            metadata.push(("clock_fallback".into(), Scalar::Str("wall_monotonic".into())));
        }
        let records: Vec<ActionRecord> = specs.into_iter().enumerate().map(|(i, spec)| ActionRecord {
            sequence: inner.sequence + i as u64 + 1, at, kind: spec.kind.into(),
            session_id: inner.session_id.clone(), layout_id: inner.layout_id.clone(),
            coordinate_space: "frame".into(), key: spec.key, button: spec.button, x: spec.x, y: spec.y,
            wheel_steps: spec.wheel_steps, reason: reason.into(), metadata: metadata.clone(),
            evidence: "recorded_request".into(),
        }).collect();
        inner.sequence += records.len() as u64;
        inner.total_records += records.len() as u64;
        for record in &records {
            self.remember_record(inner, record.clone());
        }
        inner.queue.extend(records.iter().cloned());
        if self.journal.is_some() {
            for record in &records {
                self.stage_journal(inner, json!({"event": "input_request", "record": record.to_value()}));
            }
        }
        self.changed.notify_all();
        Ok(records)
    }

    fn release_locked(&self, inner: &mut Inner, reason: &str) -> Vec<ActionRecord> {
        let pending_releases: BTreeSet<String> = inner.queue.iter()
            .filter(|r| r.kind == "key_up" && r.meta("cleanup").is_some_and(Scalar::truthy))
            .filter_map(|r| r.key.clone()).collect();
        let keys: Vec<String> = inner.held.union(&inner.dequeued_held).filter(|k| !pending_releases.contains(*k))
            .cloned().collect();
        let specs: Vec<Spec> = keys.iter().map(|k| Spec::key("key_up", k)).collect();
        if specs.is_empty() {
            inner.held.clear();
            return Vec::new();
        }
        let result = self.append(inner, specs, &truncate(reason, 512), vec![("cleanup".into(), Scalar::Bool(true))], true)
            .expect("cleanup appends never fail");
        inner.held.clear();
        result
    }

    fn abort_locked(&self, inner: &mut Inner, reason: &str) -> Vec<ActionRecord> {
        inner.canceled = true;
        inner.cancel_reason = Some(truncate(reason, 512));
        let mut retained = VecDeque::new();
        for record in std::mem::take(&mut inner.queue) {
            if record.is_cleanup() {
                retained.push_back(record);
            } else {
                if inner.retains_sequence(record.sequence) {
                    inner.discarded_sequences.insert(record.sequence);
                }
                self.stage_journal(inner, json!({"event": "input_disposition", "sequence": record.sequence,
                    "disposition": "discarded_before_receive", "session_id": record.session_id}));
            }
        }
        inner.queue = retained;
        self.release_locked(inner, reason)
    }

    fn command(&self, context: &Context,
               build: impl FnOnce(&Inner) -> Result<(Vec<Spec>, BTreeSet<String>), InputError>)
        -> Result<Vec<ActionRecord>, InputError> {
        self.transaction(|inner| {
            let attempt = (|| {
                Self::check_context(inner, &context.expected_session, &context.expected_layout)?;
                if context.reason.chars().count() > 512 {
                    return Err(rejected("reason must be a string of at most 512 characters"));
                }
                let frozen = Self::freeze_metadata(&context.metadata)?;
                if frozen.iter().rev().find(|(n, _)| n == "cleanup").is_some_and(|(_, v)| v.truthy()) {
                    return Err(rejected("cleanup metadata is reserved for dedicated cleanup operations"));
                }
                let (specs, held) = build(inner)?;
                if inner.queue.len() + specs.len() > self.queue_capacity {
                    return Err(InputError::Overflow("receiver backlog full".into()));
                }
                let result = self.append(inner, specs, &context.reason, frozen, false)?;
                inner.held = held;
                Ok(result)
            })();
            if let Err(error) = &attempt {
                self.abort_locked(inner, error.message());
            }
            attempt
        })
    }

    fn normalize_key(key: &str) -> Result<&'static str, InputError> {
        let folded = casefold(key);
        KEYS.iter().copied().find(|k| casefold(k) == folded)
            .ok_or_else(|| rejected(format!("unsupported key: {}", str_repr(key))))
    }

    pub fn key_down(&self, key: &str, context: &Context) -> Result<ActionRecord, InputError> {
        self.command(context, |inner| {
            let normalized = Self::normalize_key(key)?;
            if inner.held.contains(normalized) {
                return Err(rejected(format!("key already held: {normalized}")));
            }
            let mut held = inner.held.clone();
            held.insert(normalized.into());
            Ok((vec![Spec::key("key_down", normalized)], held))
        }).map(|mut r| r.remove(0))
    }

    pub fn key_up(&self, key: &str, context: &Context) -> Result<ActionRecord, InputError> {
        self.command(context, |inner| {
            let normalized = Self::normalize_key(key)?;
            if !inner.held.contains(normalized) {
                return Err(rejected(format!("key is not held: {normalized}")));
            }
            let mut held = inner.held.clone();
            held.remove(normalized);
            Ok((vec![Spec::key("key_up", normalized)], held))
        }).map(|mut r| r.remove(0))
    }

    pub fn press_key(&self, key: &str, context: &Context) -> Result<(ActionRecord, ActionRecord), InputError> {
        self.command(context, |inner| {
            let normalized = Self::normalize_key(key)?;
            if inner.held.contains(normalized) {
                return Err(rejected(format!("cannot press held key: {normalized}")));
            }
            Ok((vec![Spec::key("key_down", normalized), Spec::key("key_up", normalized)], inner.held.clone()))
        }).map(|r| (r[0].clone(), r[1].clone()))
    }

    fn check_point(&self, x: i64, y: i64) -> Result<(), InputError> {
        if !(0 <= x && x < self.width) || !(0 <= y && y < self.height) {
            return Err(rejected(format!("point outside {}x{} frame", self.width, self.height)));
        }
        Ok(())
    }

    fn check_button(button: &str) -> Result<(), InputError> {
        if !BUTTONS.contains(&button) {
            return Err(rejected(format!("unsupported mouse button: {}", str_repr(button))));
        }
        Ok(())
    }

    pub fn move_mouse(&self, x: i64, y: i64, context: &Context) -> Result<ActionRecord, InputError> {
        self.command(context, |inner| {
            self.check_point(x, y)?;
            Ok((vec![Spec::point("mouse_move", x, y)], inner.held.clone()))
        }).map(|mut r| r.remove(0))
    }

    pub fn click_mouse(&self, x: i64, y: i64, button: &str, context: &Context) -> Result<ActionRecord, InputError> {
        self.command(context, |inner| {
            self.check_point(x, y)?;
            Self::check_button(button)?;
            let mut spec = Spec::point("mouse_click", x, y);
            spec.button = Some(button.into());
            Ok((vec![spec], inner.held.clone()))
        }).map(|mut r| r.remove(0))
    }

    /// Press at (x, y), move to (to_x, to_y), release: one record (the end point in metadata).
    pub fn drag_mouse(&self, x: i64, y: i64, to_x: i64, to_y: i64, button: &str, context: &Context)
        -> Result<ActionRecord, InputError> {
        let mut context = context.clone();
        context.metadata.insert("to_x".into(), Scalar::Int(to_x));
        context.metadata.insert("to_y".into(), Scalar::Int(to_y));
        self.command(&context, |inner| {
            self.check_point(x, y)?;
            self.check_point(to_x, to_y)?;
            Self::check_button(button)?;
            let mut spec = Spec::point("mouse_drag", x, y);
            spec.button = Some(button.into());
            Ok((vec![spec], inner.held.clone()))
        }).map(|mut r| r.remove(0))
    }

    /// Request exactly one signed wheel notch at a pinned frame point.
    pub fn wheel_mouse(&self, x: i64, y: i64, steps: i64, context: &Context) -> Result<ActionRecord, InputError> {
        self.command(context, |inner| {
            self.check_point(x, y)?;
            if steps != -1 && steps != 1 {
                return Err(rejected("wheel steps must be exactly -1 or +1"));
            }
            let mut spec = Spec::point("mouse_wheel", x, y);
            spec.wheel_steps = Some(steps);
            Ok((vec![spec], inner.held.clone()))
        }).map(|mut r| r.remove(0))
    }

    pub fn release_all(&self, reason: &str) -> Vec<ActionRecord> {
        self.transaction(|inner| self.release_locked(inner, reason))
    }

    pub fn cancel(&self, reason: &str) -> Vec<ActionRecord> {
        self.transaction(|inner| self.abort_locked(inner, reason))
    }

    /// Preempt ordinary work and record one PageDown stop per session. This dedicated,
    /// idempotent operation is accepted even after cancellation.
    pub fn request_cleanup_stop(&self, key: &str, reason: &str, expected_session: Option<&str>,
                                expected_layout: Option<&str>) -> Result<(ActionRecord, ActionRecord), InputError> {
        self.transaction(|inner| {
            let attempt = (|| {
                if Self::normalize_key(key)? != "PageDown" {
                    return Err(rejected("only PageDown is permitted as a cleanup stop"));
                }
                if reason.chars().count() > 512 {
                    return Err(rejected("reason must be a string of at most 512 characters"));
                }
                if expected_session.is_some_and(|s| s != inner.session_id) {
                    return Err(rejected("session mismatch"));
                }
                if expected_layout.is_some_and(|l| l != inner.layout_id) {
                    return Err(rejected("layout mismatch"));
                }
                self.abort_locked(inner, reason);
                if let Some(stop) = &inner.cleanup_stop {
                    return Ok(stop.clone());
                }
                let reserve = KEYS.len() + 2;
                if inner.queue.len() + 2 > self.queue_capacity + reserve {
                    return Err(InputError::Overflow("reserved cleanup backlog full".into()));
                }
                let specs = vec![Spec::key("key_down", "PageDown"), Spec::key("key_up", "PageDown")];
                let records = self.append(inner, specs, reason, vec![("cleanup".into(), Scalar::Bool(true))], true)?;
                let stop = (records[0].clone(), records[1].clone());
                inner.cleanup_stop = Some(stop.clone());
                Ok(stop)
            })();
            if let Err(error) = &attempt {
                self.abort_locked(inner, error.message());
            }
            attempt
        })
    }

    /// `request_cleanup_stop()` with Python's defaults.
    pub fn cleanup_stop(&self) -> Result<(ActionRecord, ActionRecord), InputError> {
        self.request_cleanup_stop("PageDown", "cleanup stop", None, None)
    }

    /// Begin another ownership session; clear_records clears recent memory only.
    pub fn new_session(&self, session_id: &str, layout_id: Option<&str>, clear_records: bool) -> Result<(), InputError> {
        self.transaction(|inner| {
            let attempt = (|| {
                validate_identifier(session_id, "session_id").map_err(|e| rejected(e.0))?;
                validate_identifier(layout_id.unwrap_or(&inner.layout_id), "layout_id").map_err(|e| rejected(e.0))?;
                if !inner.held.is_empty() || !inner.queue.is_empty() || !inner.dequeued_held.is_empty() {
                    return Err(rejected("drain all outstanding requests before starting a new session"));
                }
                if session_id == inner.session_id {
                    return Err(rejected("new session requires a different session_id"));
                }
                inner.session_id = session_id.into();
                if let Some(layout) = layout_id {
                    inner.layout_id = layout.into();
                }
                if clear_records {
                    inner.records.clear();
                    inner.discarded_sequences.clear();
                    inner.dequeued_sequences.clear();
                }
                inner.cleanup_stop = None;
                inner.canceled = false;
                inner.cancel_reason = None;
                Ok(())
            })();
            if let Err(error) = &attempt {
                self.abort_locked(inner, error.message());
            }
            attempt
        })
    }

    /// Immutable recent-history snapshot, not a complete lifetime action log.
    pub fn records(&self) -> Vec<ActionRecord> {
        self.lock().records.iter().cloned().collect()
    }

    pub fn drain(&self, limit: Option<usize>) -> Vec<ActionRecord> {
        self.transaction(|inner| {
            let size = limit.map_or(inner.queue.len(), |l| l.min(inner.queue.len()));
            (0..size).map(|_| self.dequeue_locked(inner)).collect()
        })
    }

    fn dequeue_locked(&self, inner: &mut Inner) -> ActionRecord {
        let record = inner.queue.pop_front().expect("dequeue from a nonempty queue");
        if inner.retains_sequence(record.sequence) {
            inner.dequeued_sequences.insert(record.sequence);
        }
        self.stage_journal(inner, json!({"event": "input_disposition", "sequence": record.sequence,
            "disposition": "dequeued_for_receiver", "session_id": record.session_id}));
        if let Some(key) = &record.key {
            if record.kind == "key_down" {
                inner.dequeued_held.insert(key.clone());
            } else if record.kind == "key_up" {
                inner.dequeued_held.remove(key);
            }
        }
        record
    }

    pub fn get_action(&self, timeout: Option<f64>) -> Result<Option<ActionRecord>, ValueError> {
        if timeout.is_some_and(|t| !t.is_finite() || t < 0.) {
            return Err(ValueError("timeout must be finite and nonnegative".into()));
        }
        let record = {
            let mut inner = self.lock();
            let deadline = timeout.map(|t| Instant::now() + Duration::from_secs_f64(t));
            while inner.queue.is_empty() {
                match deadline {
                    None => inner = self.changed.wait(inner).unwrap_or_else(|e| e.into_inner()),
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        inner = self.changed.wait_timeout(inner, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
                    }
                }
            }
            if inner.queue.is_empty() { None } else { Some(self.dequeue_locked(&mut inner)) }
        };
        self.flush_journal();
        Ok(record)
    }

    /// Export recent history only and path+'.stats.json'; return snapshot stats.
    pub fn export_jsonl(&self, path: &Path) -> std::io::Result<Value> {
        self.flush_journal();
        let (snapshot, discarded, dequeued, stats) = {
            let inner = self.lock();
            (inner.records.iter().cloned().collect::<Vec<_>>(), inner.discarded_sequences.clone(),
             inner.dequeued_sequences.clone(), self.history_stats_locked(&inner))
        };
        let line_options = pyjson::Options { ensure_ascii: true, allow_nan: false, indent: None };
        let invalid = |e: pyjson::NanError| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
        let mut text = String::new();
        for record in &snapshot {
            let mut row = record.to_value();
            let disposition = if discarded.contains(&record.sequence) { "discarded_before_receive" }
                else if dequeued.contains(&record.sequence) { "dequeued_for_receiver" } else { "pending_receiver" };
            row.as_object_mut().unwrap().insert("disposition".into(), json!(disposition));
            text.push_str(&pyjson::dumps(&row, line_options).map_err(invalid)?);
            text.push('\n');
        }
        std::fs::write(path, text)?;
        let summary = json!({"scope": "recent_record_history", "complete_lifetime_trace": false, "history_stats": stats});
        let mut stats_path = path.as_os_str().to_owned();
        stats_path.push(".stats.json");
        std::fs::write(stats_path, pyjson::dumps(&summary,
            pyjson::Options { ensure_ascii: true, allow_nan: false, indent: Some(2) }).map_err(invalid)?)?;
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend() -> RecordingInputBackend {
        RecordingInputBackend::new(BackendOptions { width: 640, height: 480, ..Default::default() }).unwrap()
    }

    #[test]
    fn keys_are_normalized_case_insensitively_and_unknown_keys_cancel() {
        let b = backend();
        let (down, up) = b.press_key("pageup", &Context::default()).unwrap();
        assert_eq!((down.key.as_deref(), up.key.as_deref(), down.sequence, up.sequence),
                   (Some("PageUp"), Some("PageUp"), 1, 2));
        assert_eq!(down.at, up.at);
        assert_eq!(b.press_key("\u{17f}pace", &Context::default()).unwrap().0.key.as_deref(), Some("Space"));
        let error = b.press_key("Win", &Context::default()).unwrap_err();
        assert_eq!(error, InputError::Rejected("unsupported key: 'Win'".into()));
        assert!(b.canceled());
        assert_eq!(b.cancel_reason().as_deref(), Some("unsupported key: 'Win'"));
        let after = b.press_key("A", &Context::default()).unwrap_err();
        assert_eq!(after.message(), "session canceled: unsupported key: 'Win'");
    }

    #[test]
    fn points_buttons_wheel_and_metadata_are_bounded() {
        let b = backend();
        assert_eq!(b.click_mouse(640, 0, "left", &Context::default()).unwrap_err().message(), "point outside 640x480 frame");
        let b = backend();
        assert_eq!(b.click_mouse(0, 0, "back", &Context::default()).unwrap_err().message(), "unsupported mouse button: 'back'");
        let b = backend();
        assert_eq!(b.wheel_mouse(1, 1, 2, &Context::default()).unwrap_err().message(), "wheel steps must be exactly -1 or +1");
        let b = backend();
        let mut context = Context::default();
        context.metadata.insert("cleanup".into(), Scalar::Bool(true));
        assert_eq!(b.move_mouse(1, 1, &context).unwrap_err().message(),
                   "cleanup metadata is reserved for dedicated cleanup operations");
        let b = backend();
        let mut context = Context::default();
        context.metadata.insert("z".into(), Scalar::Int(1));
        context.metadata.insert("a".into(), Scalar::Float(f64::NAN));
        assert_eq!(b.move_mouse(1, 1, &context).unwrap_err().message(), "metadata numbers must be finite");
        let b = backend();
        let mut context = Context { reason: "\u{e9}".repeat(512), ..Default::default() };
        context.metadata.insert("z".into(), Scalar::Int(1));
        context.metadata.insert("a".into(), Scalar::Str("x".into()));
        let record = b.drag_mouse(1, 2, 3, 4, "right", &context).unwrap();
        assert_eq!(record.metadata.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["a", "to_x", "to_y", "z"]);
        assert_eq!(record.meta("to_y"), Some(&Scalar::Int(4)));
        let b = backend();
        let context = Context { reason: "x".repeat(513), ..Default::default() };
        assert_eq!(b.move_mouse(1, 1, &context).unwrap_err().message(),
                   "reason must be a string of at most 512 characters");
    }

    #[test]
    fn overflow_cancels_and_cleanup_stop_uses_the_reserve_once() {
        let b = RecordingInputBackend::new(BackendOptions { queue_capacity: 2, ..Default::default() }).unwrap();
        b.key_down("A", &Context::default()).unwrap();
        b.move_mouse(1, 1, &Context::default()).unwrap();
        assert_eq!(b.move_mouse(1, 1, &Context::default()).unwrap_err(), InputError::Overflow("receiver backlog full".into()));
        // The pending down was discarded; its requested hold is released by cleanup.
        assert_eq!(b.discarded_sequences(), vec![1, 2]);
        let pending = b.drain(None);
        assert_eq!(pending.iter().map(|r| (r.kind.as_str(), r.is_cleanup())).collect::<Vec<_>>(), [("key_up", true)]);
        let first = b.cleanup_stop().unwrap();
        let second = b.cleanup_stop().unwrap();
        assert_eq!(first, second);
        assert_eq!(b.pending_requests(), 2);
        assert_eq!(b.new_session("next", None, false).unwrap_err().message(),
                   "drain all outstanding requests before starting a new session");
        b.drain(None);
        b.new_session("next", Some("layout-2"), true).unwrap();
        assert!(!b.canceled());
        assert_eq!(b.records(), Vec::<ActionRecord>::new());
        assert_eq!(b.history_stats()["total_records"], 5);
        assert_eq!(b.history_stats()["evicted_records"], 5);
        assert_eq!(b.press_key("A", &Context::default()).unwrap().0.layout_id, "layout-2");
    }

    #[test]
    fn dequeued_hold_is_released_on_cancel_and_invalid_clock_rejects_ordinary_requests() {
        let b = backend();
        b.key_down("Shift", &Context::default()).unwrap();
        b.get_action(Some(0.)).unwrap().unwrap();
        let releases = b.cancel("stop");
        assert_eq!(releases.iter().map(|r| (r.kind.as_str(), r.key.clone().unwrap(), r.reason.as_str())).collect::<Vec<_>>(),
                   [("key_up", "Shift".to_string(), "stop")]);
        let b = RecordingInputBackend::new(BackendOptions { clock: Box::new(|| f64::NAN), ..Default::default() }).unwrap();
        assert_eq!(b.move_mouse(1, 1, &Context::default()).unwrap_err().message(), "clock returned an invalid timestamp");
        let (down, _) = b.cleanup_stop().unwrap();
        assert!(down.at.is_finite());
        assert_eq!(down.meta("clock_fallback"), Some(&Scalar::Str("wall_monotonic".into())));
    }

    #[test]
    fn constructor_and_timeout_validation() {
        for options in [BackendOptions { width: 0, ..Default::default() },
                        BackendOptions { record_capacity: -1, ..Default::default() },
                        BackendOptions { session_id: " ".into(), ..Default::default() },
                        BackendOptions { layout_id: "x".repeat(129), ..Default::default() }] {
            assert!(RecordingInputBackend::new(options).is_err());
        }
        let b = backend();
        assert!(b.get_action(Some(-1.)).is_err());
        assert!(b.get_action(Some(f64::INFINITY)).is_err());
        assert_eq!(b.get_action(Some(0.01)).unwrap(), None);
    }

    struct Collect(Mutex<Vec<Value>>, bool);

    impl Journal for Collect {
        fn submit(&self, event: Value) -> Result<bool, String> {
            if !self.1 {
                return Err("journal unavailable".into());
            }
            self.0.lock().unwrap().push(event);
            Ok(true)
        }
    }

    #[test]
    fn journal_and_export_record_requests_and_dispositions() {
        let journal = Arc::new(Collect(Mutex::new(Vec::new()), true));
        let b = RecordingInputBackend::new(BackendOptions {
            clock: Box::new(|| 2.5), journal: Some(journal.clone()), record_capacity: 3, ..Default::default()
        }).unwrap();
        b.press_key("A", &Context { reason: "caf\u{e9}".into(), ..Default::default() }).unwrap();
        b.get_action(Some(0.)).unwrap();
        b.click_mouse(5, 6, "left", &Context::default()).unwrap();
        b.cancel("done");
        let events = journal.0.lock().unwrap().clone();
        assert_eq!(events.iter().map(|e| e["event"].as_str().unwrap()).collect::<Vec<_>>(),
                   ["input_request", "input_request", "input_disposition", "input_request",
                    "input_disposition", "input_disposition", "input_request"]);
        assert_eq!(pyjson::dumps(&events[0], pyjson::API).unwrap(),
                   "{\"event\": \"input_request\", \"record\": {\"sequence\": 1, \"at\": 2.5, \"kind\": \"key_down\", \
                    \"session_id\": \"offline-session\", \"layout_id\": \"2560x1440\", \"coordinate_space\": \"frame\", \
                    \"key\": \"A\", \"button\": null, \"x\": null, \"y\": null, \"wheel_steps\": null, \
                    \"reason\": \"caf\u{e9}\", \"metadata\": [], \"evidence\": \"recorded_request\"}}");
        let directory = std::env::temp_dir().join(format!("bsgo-input-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("requests.jsonl");
        let stats = b.export_jsonl(&path).unwrap();
        let lines = std::fs::read_to_string(&path).unwrap();
        let dispositions: Vec<String> = lines.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap()["disposition"].as_str().unwrap().to_string()).collect();
        assert_eq!(dispositions, ["discarded_before_receive", "discarded_before_receive", "pending_receiver"]);
        assert!(lines.is_ascii());
        assert_eq!(lines.lines().last().unwrap(),
                   "{\"sequence\": 4, \"at\": 2.5, \"kind\": \"key_up\", \"session_id\": \"offline-session\", \
                    \"layout_id\": \"2560x1440\", \"coordinate_space\": \"frame\", \"key\": \"A\", \"button\": null, \
                    \"x\": null, \"y\": null, \"wheel_steps\": null, \"reason\": \"done\", \"metadata\": [[\"cleanup\", true]], \
                    \"evidence\": \"recorded_request\", \"disposition\": \"pending_receiver\"}");
        assert_eq!(stats["first_retained_sequence"], 2);
        let summary = std::fs::read_to_string(directory.join("requests.jsonl.stats.json")).unwrap();
        assert!(summary.starts_with("{\n  \"scope\": \"recent_record_history\",\n  \"complete_lifetime_trace\": false,"));
        std::fs::remove_dir_all(directory).unwrap();
        let broken = RecordingInputBackend::new(BackendOptions {
            journal: Some(Arc::new(Collect(Mutex::new(Vec::new()), false))), ..Default::default()
        }).unwrap();
        broken.press_key("A", &Context::default()).unwrap();
        assert_eq!((broken.history_stats()["submit_failures"].as_u64(), broken.history_stats()["logging_gaps"].as_u64()),
                   (Some(2), Some(2)));
    }
}
