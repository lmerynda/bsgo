//! The ship layer every Wingman program runs on: input with delivery checks, and readings (`ship.py`).
//!
//! One `Ship` per run. Programs (program) decide; the ship only does and reads:
//!
//! - input: `press`, `click`, `hover`. Each waits for the game to be in front, is checked
//!   by the run's delivery gate, and returns when the dispatcher confirms the
//!   injection (or raises). Keys in `cleanup_keys` pass the gate even after a stop
//!   or a hull loss, so a program can always switch off what it switched on.
//! - readings: `latest` / `fresh` snapshots, `field`, the target `card`, the HUD
//!   `scale`, own `hull_ok` and `energy`, and `capture` for a fresh image.
//!
//! The gate for everything else: not canceled, and a fresh image with at least
//! `hull_floor` of the hull (half unless the program sets its own), or the program's own
//! `guard` when it gives one.
//!
//! Deviations: the dispatcher is the `Dispatcher` trait (Python duck-typed it); `scale` is the
//! number or None; Python's module-level `HUD_LOST_SECONDS` patch is `HudWatch::seconds`.

use crate::event_log;
use crate::exception::Exception;
use crate::input::{ActionRecord, Context, InputError, RecordingInputBackend};
use crate::manual_assist::HULL_FLOOR;
use crate::native_input::{DELIVERY_SECONDS, DeliveryRecord};
use crate::pyjson::{round_int, round_to};
use crate::state::Snapshot;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const HUD_LOST_SECONDS: f64 = 60.0;

pub type Observe = Arc<dyn Fn() -> Result<Option<Arc<Snapshot>>, Exception> + Send + Sync>;
pub type Frame = Arc<dyn Fn() -> Result<RgbImage, Exception> + Send + Sync>;
pub type Guard = Arc<dyn Fn(&ActionRecord) -> bool + Send + Sync>;
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;
pub type OnWait = Arc<dyn Fn(&str) + Send + Sync>;

fn monotonic() -> f64 {
    crate::clock::monotonic()
}

fn sleep(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds));
}

/// What the ship needs of the native input dispatcher.
pub trait Dispatcher: Send + Sync {
    fn start(&self) -> Result<(), Exception>;
    fn stop(&self, timeout: f64) -> Result<bool, Exception>;
    fn deliveries(&self) -> Vec<DeliveryRecord>;
    fn error(&self) -> Option<String>;
    /// The deliveries as plain records, for the diagnostic run.
    fn delivery_values(&self) -> Result<Vec<Value>, String> {
        Ok(self.deliveries().iter().map(DeliveryRecord::to_value).collect())
    }
}

/// Python's `dispatcher_factory(backend, journal)`: one dispatcher consuming one run's backend.
pub type DispatcherFactory = Arc<dyn Fn(Arc<RecordingInputBackend>, Option<Arc<dyn crate::input::Journal>>)
    -> Result<Arc<dyn Dispatcher>, Exception> + Send + Sync>;

impl Dispatcher for Arc<crate::native_input::NativeInputDispatcher> {
    fn start(&self) -> Result<(), Exception> {
        crate::native_input::NativeInputDispatcher::start(self).map_err(|e| Exception::new("NativeDispatchError", e.0))
    }
    fn stop(&self, timeout: f64) -> Result<bool, Exception> {
        crate::native_input::NativeInputDispatcher::stop(self, timeout).map_err(|e| Exception::new("NativeDispatchError", e.0))
    }
    fn deliveries(&self) -> Vec<DeliveryRecord> {
        crate::native_input::NativeInputDispatcher::deliveries(self)
    }
    fn error(&self) -> Option<String> {
        crate::native_input::NativeInputDispatcher::error(self)
    }
}

/// Whether the game is still there: a run's own-ship hull must read within `seconds` of the
/// run's first look and of its last reading (live 2026-11-24: the server dropped the connection, the game showed
/// "CONNECTION LOST", and a farm waited 15 minutes on a screen with no HUD). Fog and
/// explosions hide it for seconds, not a minute.
///
/// `check(snapshot, frame)` is None while all is well, else why the run should end:
/// "game_disconnected" when the frame shows the connection-lost screen, else "hud_lost".
pub struct HudWatch {
    pub seconds: f64,
    clock: Clock,
    pub seen: Option<f64>,
}

impl HudWatch {
    pub fn new(seconds: Option<f64>, clock: Option<Clock>) -> Self {
        HudWatch { seconds: seconds.unwrap_or(HUD_LOST_SECONDS), clock: clock.unwrap_or_else(|| Arc::new(monotonic)), seen: None }
    }

    pub fn check(&mut self, snapshot: Option<&Snapshot>, frame: Option<&Frame>) -> Option<String> {
        let now = (self.clock)();
        let hull = snapshot.filter(|s| s.healthy).and_then(|s| s.fields.get("hull_current").map(|h| (s, h)));
        if let Some((snapshot, hull)) = hull
            && hull.valid && !hull.value.is_null() && hull.observed_at == snapshot.acquired_at
            && 0.0 <= now - snapshot.acquired_at && now - snapshot.acquired_at < 2.0 {
            self.seen = Some(now);
            return None;
        }
        // Unread from the first look on: the clock starts here. A run started on the CONNECTION
        // LOST screen waited for good, and so did one whose HUD went before its first look
        // (a farm's start took 0.56 s in tests, longer than the HUD lasted).
        let seen = *self.seen.get_or_insert(now);
        if now - seen < self.seconds {
            return None;
        }
        // A capture refused (the game not in front) says nothing either way.
        let image = frame.and_then(|frame| frame().ok());
        let reason = if crate::dialogs::connection_lost(image.as_ref()) { "game_disconnected" } else { "hud_lost" };
        Some(format!("{reason}: own-ship hull unread for {} s", round_int(now - seen)))
    }
}

/// `Ship(...)`'s keyword arguments, with Python's defaults.
pub struct ShipOptions {
    pub observe: Observe,
    pub frame: Frame,
    pub cancel_file: PathBuf,
    pub focused: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub focus_wait: f64,
    pub delivery_timeout: f64,
    pub on_wait: Option<OnWait>,
    pub guard: Option<Guard>,
    pub hull_wait: f64,
    pub hull_floor: f64,
}

impl ShipOptions {
    pub fn new(observe: Observe, frame: Frame, cancel_file: impl Into<PathBuf>) -> Self {
        ShipOptions { observe, frame, cancel_file: cancel_file.into(), focused: None, focus_wait: 300.0, delivery_timeout: DELIVERY_SECONDS,
                      on_wait: None, guard: None, hull_wait: 30.0, hull_floor: HULL_FLOOR }
    }
}

/// What the delivery gate reads, shared with the dispatcher's thread.
struct Gate {
    cancel_path: PathBuf,
    cleanup_keys: Mutex<BTreeSet<String>>,
    guard: Option<Guard>,
    observe: Observe,
    hull_floor: f64,
}

impl Gate {
    fn canceled(&self) -> bool {
        // An unreadable stop file counts as a stop.
        self.cancel_path.try_exists().unwrap_or(true)
    }

    fn latest(&self) -> Option<Arc<Snapshot>> {
        (self.observe)().ok().flatten().filter(|s| s.healthy)
    }

    fn allowed(&self, record: &ActionRecord) -> bool {
        if record.key.as_ref().is_some_and(|key| self.cleanup_keys.lock().unwrap_or_else(|e| e.into_inner()).contains(key)) {
            return true;
        }
        if self.canceled() {
            return false;
        }
        match &self.guard {
            Some(guard) => guard(record),
            None => hull_ok(self.latest().as_deref(), self.hull_floor),
        }
    }
}

/// A live hull of at least `floor` of the maximum.
fn hull_ok(snapshot: Option<&Snapshot>, floor: f64) -> bool {
    let number = |name: &str| Ship::field(snapshot, name).filter(Value::is_number).and_then(|v| v.as_f64());
    match (number("hull_current"), number("hull_max")) {
        (Some(hull), Some(maximum)) => 0.0 < hull && hull <= maximum && hull >= floor * maximum,
        _ => false,
    }
}

pub(crate) fn input_error(error: InputError) -> Exception {
    match error {
        InputError::Rejected(message) => Exception::new("InputRejected", message),
        InputError::Overflow(message) => Exception::new("InputOverflow", message),
    }
}

/// Exceptions Python's `except RuntimeError` catches: it and its subclasses here.
fn is_runtime(exc: &Exception) -> bool {
    ["RuntimeError", "InputRejected", "InputOverflow"].contains(&exc.kind.as_str())
}

pub struct Ship {
    pub backend: Arc<RecordingInputBackend>,
    pub observe: Observe,
    pub frame: Frame,
    pub hull_wait: f64,
    pub hull_floor: f64,
    pub cancel_path: PathBuf,
    pub focused: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub focus_wait: f64,
    pub delivery_timeout: f64,
    pub on_wait: OnWait,
    dispatcher: Mutex<Option<Arc<dyn Dispatcher>>>,
    pub hud: Mutex<HudWatch>,
    gate: Arc<Gate>,
}

/// `Path(p).resolve()` for a path that may not exist yet.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => crate::trace::resolved(parent).map(|p| p.join(name)).unwrap_or(absolute),
        _ => absolute,
    }
}

impl Ship {
    pub fn new(backend: Arc<RecordingInputBackend>, options: ShipOptions) -> Result<Self, Exception> {
        let cancel_path = resolve(&options.cancel_file);
        let gate = Arc::new(Gate { cancel_path: cancel_path.clone(), cleanup_keys: Mutex::new(BTreeSet::new()),
                                   guard: options.guard, observe: options.observe.clone(), hull_floor: options.hull_floor });
        let checked = gate.clone();
        backend.set_delivery_contract(Arc::new(move |record: &ActionRecord| checked.allowed(record)), None)
            .map_err(Exception::runtime)?;
        Ok(Ship {
            backend, observe: options.observe, frame: options.frame, hull_wait: options.hull_wait, hull_floor: options.hull_floor,
            cancel_path, focused: options.focused, focus_wait: options.focus_wait, delivery_timeout: options.delivery_timeout,
            on_wait: options.on_wait.unwrap_or_else(|| Arc::new(|_reason: &str| {})), dispatcher: Mutex::new(None),
            hud: Mutex::new(HudWatch::new(None, None)), gate,
        })
    }

    pub fn set_dispatcher(&self, dispatcher: Option<Arc<dyn Dispatcher>>) {
        *self.dispatcher.lock().unwrap_or_else(|e| e.into_inner()) = dispatcher;
    }

    pub fn dispatcher(&self) -> Option<Arc<dyn Dispatcher>> {
        self.dispatcher.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Keys that pass the gate even after a stop or a hull loss.
    pub fn add_cleanup_key(&self, key: &str) {
        self.gate.cleanup_keys.lock().unwrap_or_else(|e| e.into_inner()).insert(key.into());
    }

    /// `cleanup_keys.discard(key)`: the key is gated again.
    pub fn remove_cleanup_key(&self, key: &str) {
        self.gate.cleanup_keys.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }

    pub fn cleanup_keys(&self) -> BTreeSet<String> {
        self.gate.cleanup_keys.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn is_cleanup(&self, key: &str) -> bool {
        self.gate.cleanup_keys.lock().unwrap_or_else(|e| e.into_inner()).contains(key)
    }

    // Readings.
    pub fn canceled(&self) -> bool {
        self.gate.canceled()
    }

    /// Why the game is gone (HudWatch: "game_disconnected: ...", "hud_lost: ..."), or None.
    pub fn game_lost(&self) -> Option<String> {
        let snapshot = (self.observe)().ok().flatten();
        let frame = self.frame.clone();
        self.hud.lock().unwrap_or_else(|e| e.into_inner()).check(snapshot.as_deref(), Some(&frame))
    }

    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        self.gate.latest()
    }

    /// The first healthy snapshot captured after `after` (monotonic), or None.
    pub fn fresh(&self, after: f64, timeout: f64) -> Option<Arc<Snapshot>> {
        let deadline = monotonic() + timeout;
        while monotonic() < deadline {
            if let Some(snapshot) = self.latest().filter(|s| s.acquired_at > after) {
                return Some(snapshot);
            }
            sleep(0.05);
        }
        None
    }

    /// A field read in this very image, or None.
    pub fn field(snapshot: Option<&Snapshot>, name: &str) -> Option<Value> {
        let snapshot = snapshot?;
        let value = snapshot.fields.get(name)?;
        (value.valid && value.observed_at == snapshot.acquired_at && !value.value.is_null()).then(|| value.value.clone())
    }

    /// The selected-target card ({present, current_hp, max_hp, shield_*, distance, ...}) or {}.
    pub fn card(&self, snapshot: Option<&Snapshot>) -> Map<String, Value> {
        Self::field(snapshot, "selected_target").and_then(|v| v.as_object().cloned()).unwrap_or_default()
    }

    pub fn scale(&self, snapshot: Option<&Snapshot>) -> Option<f64> {
        Self::field(snapshot, "hud_scale").and_then(|v| v.get("scale").and_then(Value::as_f64))
    }

    /// A live hull of at least `hull_floor` of the maximum.
    pub fn hull_ok(&self, snapshot: Option<&Snapshot>) -> bool {
        hull_ok(snapshot, self.hull_floor)
    }

    pub fn hull_lost(&self, snapshot: Option<&Snapshot>) -> bool {
        Self::field(snapshot, "hull_current").is_some() && !self.hull_ok(snapshot)
    }

    pub fn energy(&self, snapshot: Option<&Snapshot>) -> Option<f64> {
        let telemetry = Self::field(snapshot, "ship_telemetry")?;
        let telemetry = telemetry.as_object()?;
        let number = |name: &str| telemetry.get(name).filter(|v| v.is_number()).and_then(Value::as_f64);
        match (number("energy_current"), number("energy_max")) {
            (Some(current), Some(maximum)) if maximum != 0.0 => Some(current / maximum),
            _ => None,
        }
    }

    /// A fresh image. A failed capture is tried again every 0.5 s for `retry_for` s:
    /// focus may have left, or a topmost window covers the game without taking focus
    /// (live: "Copilot Quick View" ended a Gemino farm).
    pub fn capture(&self, retry_for: f64) -> Result<RgbImage, Exception> {
        let until = monotonic() + retry_for;
        let mut failed: Option<f64> = None;
        loop {
            self.wait_focus(false)?;
            match (self.frame)() {
                Err(exc) => {
                    if failed.is_none() {
                        failed = Some(monotonic());
                        event_log::emit("ship", "capture_failed", None, json!({"error": exc.described(), "retry_for": retry_for,
                                                                              "canceled": self.canceled()}));
                    }
                    if monotonic() >= until || self.canceled() {
                        event_log::emit("ship", "capture_given_up", None, json!({"error": exc.described(),
                            "seconds": round_to(monotonic() - failed.unwrap(), 1), "canceled": self.canceled()}));
                        return Err(exc);
                    }
                    (self.on_wait)("waiting_for_clear_game_window");
                    sleep(0.5);
                }
                Ok(frame) => {
                    if let Some(failed) = failed {
                        event_log::emit("ship", "capture_recovered", None, json!({"seconds": round_to(monotonic() - failed, 1)}));
                    }
                    return Ok(frame);
                }
            }
        }
    }

    // Input.

    /// Captures and inputs need the game in front: wait for it rather than fail.
    ///
    /// Cleanup keys wait through a stop too and never raise: the dispatcher
    /// refuses, fatally, any key while another window is in front.
    pub fn wait_focus(&self, cleanup: bool) -> Result<(), Exception> {
        let Some(focused) = &self.focused else { return Ok(()) };
        if focused() {
            return Ok(());
        }
        let lost = monotonic();
        event_log::emit("ship", "focus_lost", None, json!({"cleanup": cleanup}));
        let until = lost + self.focus_wait;
        while monotonic() < until && (cleanup || !self.canceled()) {
            (self.on_wait)("waiting_for_game_focus");
            sleep(0.5);
            if focused() {
                event_log::emit("ship", "focus_regained", None, json!({"seconds": round_to(monotonic() - lost, 1)}));
                sleep(0.5); // let the window settle in front before capturing
                return Ok(());
            }
        }
        event_log::emit("ship", "focus_wait_ended", None, json!({"seconds": round_to(monotonic() - lost, 1),
                                                                 "canceled": self.canceled(), "cleanup": cleanup}));
        if !self.canceled() && !cleanup {
            return Err(Exception::runtime("game_window_not_in_front"));
        }
        Ok(())
    }

    fn delivered(&self, first: &ActionRecord, last: &ActionRecord, label: &str) -> Result<f64, Exception> {
        let Some(dispatcher) = self.dispatcher() else {
            return Err(Exception::new("AttributeError", "'NoneType' object has no attribute 'deliveries'"));
        };
        let deadline = monotonic() + self.delivery_timeout;
        while monotonic() < deadline {
            let done: HashMap<Option<u64>, DeliveryRecord> = dispatcher.deliveries().into_iter().map(|r| (r.request_sequence, r)).collect();
            if let Some(error) = dispatcher.error() {
                return Err(Exception::runtime(error));
            }
            if let (Some(head), Some(tail)) = (done.get(&Some(first.sequence)), done.get(&Some(last.sequence))) {
                if head.outcome != "injected" {
                    return Err(Exception::runtime(format!("{label}_not_delivered: {}", head.outcome)));
                }
                return Ok(tail.at);
            }
            sleep(0.01);
        }
        Err(Exception::runtime(format!("{label}_delivery_timeout")))
    }

    /// Live: one click was refused by the gate (no fresh half-hull image at that
    /// instant) and ended a run that had mined five rocks. Try again on a fresh
    /// image, twice; a stop or a real hull loss still ends it.
    fn retried(&self, send: impl Fn() -> Result<f64, Exception>) -> Result<f64, Exception> {
        let mut attempt = 0;
        loop {
            let exc = match send() {
                Ok(at) => return Ok(at),
                Err(exc) => exc,
            };
            if !is_runtime(&exc) || !exc.message.contains("skipped_dependency") || self.canceled() {
                return Err(exc);
            }
            // An unread hull is waited for first (live 2026-11-22: a run started right after
            // the game restarted read no hull until the new window's HUD factor was confirmed).
            let snapshot = self.hull_read(monotonic());
            if let Some(snapshot) = snapshot.as_deref().filter(|s| self.hull_lost(Some(s))) {
                event_log::emit("ship", "hull_guard", None, json!({"hull": Self::field(Some(snapshot), "hull_current"),
                    "maximum": Self::field(Some(snapshot), "hull_max"), "floor": crate::pyjson::float(self.hull_floor)}));
                // Named, so the ending reads as the hull (a threat), not as a code fault.
                return Err(Exception::runtime(format!("hull_below_half: {}", exc.message)));
            }
            if attempt == 2 {
                return Err(exc);
            }
            attempt += 1;
        }
    }

    /// The first fresh snapshot after `after` whose hull reads, waiting up to `hull_wait` s;
    /// else the last fresh one, or None.
    pub fn hull_read(&self, after: f64) -> Option<Arc<Snapshot>> {
        let deadline = monotonic() + self.hull_wait;
        let (mut snapshot, mut after) = (None, after);
        while !self.canceled() {
            if let Some(latest) = self.fresh(after, 2.0) {
                after = latest.acquired_at;
                let read = Self::field(Some(&latest), "hull_current").is_some();
                snapshot = Some(latest);
                if read {
                    return snapshot;
                }
            }
            if monotonic() >= deadline {
                break;
            }
            (self.on_wait)("waiting_for_hull_reading");
        }
        snapshot
    }

    fn context(reason: &str) -> Context {
        Context { reason: reason.into(), ..Context::default() }
    }

    /// Press and release `key`; the delivery time. Cleanup keys are never retried or refused.
    pub fn press(&self, key: &str, reason: Option<&str>) -> Result<f64, Exception> {
        let cleanup = self.is_cleanup(key);
        let reason = reason.map_or_else(|| format!("key_{}", key.to_lowercase()), str::to_string);
        let send = || {
            self.wait_focus(cleanup)?;
            let (down, up) = self.backend.press_key(key, &Self::context(&reason)).map_err(input_error)?;
            self.delivered(&down, &up, key)
        };
        if cleanup { send() } else { self.retried(send) }
    }

    /// Rest the mouse on (x, y), as for a tooltip.
    pub fn hover(&self, x: i64, y: i64, reason: &str) -> Result<f64, Exception> {
        self.retried(|| {
            self.wait_focus(false)?;
            let record = self.backend.move_mouse(x, y, &Self::context(reason)).map_err(input_error)?;
            self.delivered(&record, &record, reason)
        })
    }

    /// Press at (x, y), move to (to_x, to_y), release (an item into a slot).
    pub fn drag(&self, x: i64, y: i64, to_x: i64, to_y: i64, reason: &str, button: &str) -> Result<f64, Exception> {
        self.retried(|| {
            self.wait_focus(false)?;
            let record = self.backend.drag_mouse(x, y, to_x, to_y, button, &Self::context(reason)).map_err(input_error)?;
            self.delivered(&record, &record, reason)
        })
    }

    pub fn click(&self, x: i64, y: i64, reason: &str, button: &str) -> Result<f64, Exception> {
        self.retried(|| {
            self.wait_focus(false)?;
            let record = self.backend.click_mouse(x, y, button, &Self::context(reason)).map_err(input_error)?;
            self.delivered(&record, &record, reason)
        })
    }
}
