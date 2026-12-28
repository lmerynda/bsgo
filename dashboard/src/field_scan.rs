//! Scan run: scan this view, move a little, scan the new view; repeat until stopped
//! (`field_scan.py`).
//!
//! Each cycle runs the bounded visible pass (visible_scan_probe). While a pass still scanned
//! something, the next pass scans the same view again; after a pass with nothing left to
//! scan the stopped ship first turns to look around, up to `max_turns` views; then comes one move of at most
//! `max_distance` m toward the next dense spot: a left click on empty space inside the
//! densest cluster of brown (unscanned or out-of-range) rocks steers the ship there
//! (visible_scan_vision.dense_heading), PageUp gives full throttle, and the distance is added
//! up from the HUD speed on each fresh image; PageDown comes `brake_margin` m early for the
//! coast, then two fresh images must read speed 0 before the next pass. Without a dense spot
//! the stopped ship turns on: a right-click on empty sky at the view's edge (turn_point), up to
//! `circle_turns` times in a row, back to the first view; then the run ends. After every move or turn the next pass waits
//! for the view to hold still (live, passes right after a move ended at once on a turning view). A hull below half ends the run (it may regenerate while scanning); PageDown
//! is always allowed through, also after a stop request. It reads the dashboard's live
//! observations, like Auto-fight, and one fresh frame per move from `frame` for the heading.
//!
//! Deviations: `heading_of` names what Python calls as `dense_heading(image, straight=True)`,
//! so a test can give the heading; `moving_state["on"]` is an `AtomicBool`; the distance
//! limits are written as floats (Python's defaults are floats).

use crate::diagnostics::{DiagnosticRun, RunJournal, Settings, write_json};
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::{ActionRecord, BackendOptions, RecordingInputBackend};
use crate::native_input::DELIVERY_SECONDS;
use crate::manual_assist::{SnapshotProvider, hull_ok, truthy};
use crate::pyjson::{float, round_int, round_to};
use crate::scan_probe::{cancel_exists, input_exception, monotonic, number, reason as context, resolve};
use crate::ship::{Dispatcher, DispatcherFactory};
use crate::state::Snapshot;
use crate::stationary_scan::py_eq;
use image::RgbImage;
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Pass outcomes after which the run cannot go on (anything else: move and rescan).
pub const FATAL: [&str; 5] = ["cancel_requested", "fresh_stopped_scene_with_half_hull_required",
                              "energy_reserve_unverified_or_low", "input_not_delivered", "input_delivery_timeout"];

pub const RETRY: [&str; 2] = ["view_changed_restart_scan", "fresh_stopped_scene_with_half_hull_required"];

/// One visible pass into the given directory: its outcome.
pub type PassRunner = Box<dyn FnMut(&Path) -> Result<Map<String, Value>, Exception>>;
/// One fresh frame for the heading.
pub type FrameProvider = Box<dyn Fn() -> Result<Option<RgbImage>, Exception>>;
/// Where to steer in a frame: `{"x", "y", "rocks", ...}`, or None.
pub type HeadingOf = Box<dyn Fn(&RgbImage) -> Option<Value>>;

/// Along the belt: `dense_heading(image, straight=True)`.
pub fn along_the_belt() -> HeadingOf {
    Box::new(|image| crate::visible_scan_vision::dense_heading(image, 350.0, 3, None, true))
}

/// `run_field_scan(...)`'s keyword arguments past the runner and factory, with Python's defaults.
pub struct FieldScanOptions {
    pub observe: SnapshotProvider,
    pub configuration: Value,
    pub profile: String,
    pub frame_size: (u32, u32),
    pub cancel_file: PathBuf,
    pub scope: String,
    pub cycles: Option<i64>,
    pub frame: Option<FrameProvider>,
    pub heading_of: HeadingOf,
    /// Where to right-click to turn the stopped ship, or None.
    pub turn_of: HeadingOf,
    /// Views looked at by turning before a move.
    pub max_turns: usize,
    /// Turns in a row without a dense spot before the run ends: the whole circle.
    pub circle_turns: usize,
    /// Longest wait for the view to change (after a turn) and hold still.
    pub settle_seconds: f64,
    pub max_distance: f64,
    pub brake_margin: f64,
    pub max_move_seconds: f64,
    pub stop_timeout: f64,
    pub turn_seconds: f64,
    pub delivery_timeout: f64,
    /// True from PageUp until the stop is seen, so the caller's stop/pause gate still lets
    /// the stop key through (as Auto-fight's G).
    pub moving_state: Option<Arc<AtomicBool>>,
    pub focused: Option<Box<dyn Fn() -> bool>>,
    pub focus_wait: f64,
}

impl FieldScanOptions {
    pub fn new(observe: SnapshotProvider, profile: &str, frame_size: (u32, u32), cancel_file: &Path) -> Self {
        FieldScanOptions {
            observe, configuration: json!({}), profile: profile.into(), frame_size, cancel_file: cancel_file.into(),
            scope: "native".into(), cycles: None, frame: None, heading_of: along_the_belt(),
            turn_of: Box::new(crate::visible_scan_vision::turn_point), max_turns: 4, circle_turns: 13, settle_seconds: 6.0, max_distance: 1000.0,
            brake_margin: 150.0, max_move_seconds: 60.0, stop_timeout: 30.0, turn_seconds: 1.5, delivery_timeout: DELIVERY_SECONDS,
            moving_state: None, focused: None, focus_wait: 300.0,
        }
    }
}

/// How the run stopped early: Python's `NoHeading` (nothing dense to steer toward: end the
/// run instead of flying blind) or any other exception.
enum Stop {
    NoHeading(String),
    Failed(Exception),
}

impl From<Exception> for Stop {
    fn from(error: Exception) -> Self {
        Stop::Failed(error)
    }
}

fn sleep(seconds: f64) {
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0)));
}

fn wall_time() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `str(value)` of a JSON value.
fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn field(snapshot: Option<&Snapshot>, name: &str) -> Option<Value> {
    let snapshot = snapshot?;
    snapshot.fields.get(name).filter(|f| f.valid && f.observed_at == snapshot.acquired_at).map(|f| f.value.clone())
        .filter(|v| !v.is_null())
}

fn latest(observe: &SnapshotProvider) -> Option<Arc<Snapshot>> {
    observe().ok().flatten().filter(|s| s.healthy)
}

/// At least half the hull, as a share of the maximum (it regenerates while working, and an
/// improved hull only changes the maximum).
fn hull_ok_now(snapshot: Option<&Snapshot>) -> bool {
    match (number(field(snapshot, "hull_current").as_ref()), number(field(snapshot, "hull_max").as_ref())) {
        (Some(hull), Some(maximum)) => hull_ok(hull, maximum),
        _ => false,
    }
}

fn speed_is_zero(snapshot: Option<&Snapshot>) -> bool {
    field(snapshot, "speed").is_some_and(|v| py_eq(&v, &json!(0)))
}

struct Run<'a> {
    o: &'a FieldScanOptions,
    cancel_path: PathBuf,
    diagnostic: Arc<DiagnosticRun>,
    backend: Arc<RecordingInputBackend>,
    dispatcher: Option<Arc<dyn Dispatcher>>,
    result: Map<String, Value>,
    legs: Vec<Map<String, Value>>,
    clicks: i64,
    scans: i64,
    turns: usize,
    decisions: VecDeque<Value>,
}

impl Run<'_> {
    fn canceled(&self) -> bool {
        cancel_exists(&self.cancel_path)
    }

    fn decide(&mut self, kind: &str, detail: &[(&str, Value)]) {
        let mut row = Map::new();
        row.insert("at".into(), float(round_to(wall_time(), 1)));
        row.insert("kind".into(), json!(kind));
        for (k, v) in detail {
            row.insert((*k).into(), v.clone());
        }
        if self.decisions.len() == 12 {
            self.decisions.pop_front();
        }
        self.decisions.push_back(Value::Object(row));
    }

    fn publish(&mut self, step: &str, extra: &[(&str, Value)]) {
        let mut state = Map::new();
        state.insert("step".into(), json!(step));
        state.insert("cycle".into(), self.result["cycles"].clone());
        state.insert("moves".into(), self.result["moves"].clone());
        state.insert("clicks".into(), json!(self.clicks));
        state.insert("scans".into(), json!(self.scans));
        state.insert("resources".into(), self.result["resources"].clone());
        state.insert("decisions".into(), Value::Array(self.decisions.iter().cloned().collect()));
        state.insert("limits".into(), json!({"max_distance": float(self.o.max_distance)}));
        for (k, v) in extra {
            state.insert((*k).into(), v.clone());
        }
        self.result.insert("loop".into(), Value::Object(state.clone()));
        self.diagnostic.update_execution(Update { phase: Some(step.into()), loop_step: Some(Value::Object(state)),
            progress: Some(format!("{} views scanned, {} moves", self.result["cycles"], self.result["moves"])),
            processing: Some("scanning a view, then moving a little".into()), waiting_for: Some(step.into()),
            expected_next_step: Some("stop with F8 or the panel".into()), ..Update::default() });
    }

    fn delivered(&self, first: &ActionRecord, last: &ActionRecord, label: &str) -> Result<f64, Exception> {
        let dispatcher = self.dispatcher.as_ref().expect("dispatcher");
        let deadline = monotonic() + self.o.delivery_timeout;
        while monotonic() < deadline {
            let done = crate::scan_probe::by_request(dispatcher.deliveries());
            if let Some(error) = dispatcher.error() {
                return Err(Exception::runtime(error));
            }
            if let (Some(first), Some(last)) = (done.get(&first.sequence), done.get(&last.sequence)) {
                if first.outcome != "injected" {
                    return Err(Exception::runtime(format!("{label}_not_delivered: {}", first.outcome)));
                }
                return Ok(last.at);
            }
            sleep(0.01);
        }
        Err(Exception::runtime(format!("{label}_delivery_timeout")))
    }

    /// Keys need the game in front (the dispatcher refuses them, fatally, otherwise): wait
    /// for it. Live, the player typed in another window while a move ran and the stop key
    /// was refused. The stop key waits through a stop.
    fn wait_focus(&mut self, cleanup: bool) -> Result<(), Exception> {
        let Some(focused) = &self.o.focused else { return Ok(()) };
        if focused() {
            return Ok(());
        }
        let until = monotonic() + self.o.focus_wait;
        while monotonic() < until && (cleanup || !self.canceled()) {
            self.publish("waiting_for_game_focus", &[]);
            sleep(0.5);
            if (self.o.focused.as_ref().unwrap())() {
                sleep(0.5);
                return Ok(());
            }
        }
        if !self.canceled() && !cleanup {
            return Err(Exception::runtime("game_window_not_in_front"));
        }
        Ok(())
    }

    fn press(&mut self, key: &str) -> Result<f64, Exception> {
        self.wait_focus(key == "PageDown")?;
        let (down, up) = self.backend.press_key(key, &context(&format!("field_scan_{}", key.to_lowercase())))
            .map_err(input_exception)?;
        self.delivered(&down, &up, key)
    }

    /// Two fresh images after `at` that read speed 0; false on timeout.
    fn stopped_after(&self, at: f64) -> bool {
        let (deadline, mut seen, mut zero) = (monotonic() + self.o.stop_timeout, None, 0);
        while monotonic() < deadline {
            if let Some(snapshot) = latest(&self.o.observe)
                && snapshot.acquired_at > at && Some(snapshot.sequence) != seen {
                seen = Some(snapshot.sequence);
                zero = if speed_is_zero(Some(&snapshot)) { zero + 1 } else { 0 };
                if zero >= 2 {
                    return true;
                }
            }
            sleep(0.1);
        }
        false
    }

    /// Where the next dense spot is, from one fresh frame; None: nowhere to go.
    fn heading(&self) -> Option<Value> {
        let image = (self.o.frame.as_ref()?)().ok().flatten()?;
        (self.o.heading_of)(&image) // along the belt
    }

    fn set_leg(&mut self, travelled: Value) {
        self.legs.last_mut().unwrap().insert("travelled_m".into(), travelled);
        self.result.insert("legs".into(), Value::Array(self.legs.iter().cloned().map(Value::Object).collect()));
    }

    fn moving(&self, on: bool) {
        if let Some(state) = &self.o.moving_state {
            state.store(on, Ordering::SeqCst);
        }
    }

    fn fingerprint(&self) -> Option<Vec<u8>> {
        let image = (self.o.frame.as_ref()?)().ok().flatten()?;
        crate::visible_scan_vision::view_fingerprint(&image)
    }

    /// Wait until three frames in a row show the same view (and, with `before`, a view
    /// unlike it), at most `settle_seconds`; whether it settled.
    fn settle(&self, before: Option<&[u8]>) -> bool {
        let deadline = monotonic() + self.o.settle_seconds;
        let (mut changed, mut last, mut still) = (before.is_none(), None::<Vec<u8>>, 0);
        while monotonic() < deadline && !self.canceled() {
            let current = self.fingerprint();
            if current.is_none() {
                return false;
            }
            changed = changed || !crate::visible_scan_vision::same_view(before, current.as_deref());
            still = if last.is_some() && crate::visible_scan_vision::same_view(last.as_deref(), current.as_deref()) { still + 1 } else { 0 };
            last = current;
            if changed && still >= 2 {
                return true;
            }
            sleep(0.3);
        }
        false
    }

    /// Turn the stopped ship to a new view: a right-click on empty sky at the edge sets its
    /// orientation (left clicks barely turn a stopped ship). False with no clear sky to click.
    fn turn(&mut self) -> Result<bool, Stop> {
        let Some(image) = (self.o.frame.as_ref().map(|frame| frame()).transpose()?).flatten() else { return Ok(false) };
        let Some(point) = (self.o.turn_of)(&image) else { return Ok(false) };
        let before = crate::visible_scan_vision::view_fingerprint(&image);
        self.turns += 1;
        self.decide("turn", &[("turns", json!(self.turns))]);
        self.publish("turning", &[]);
        self.wait_focus(false)?;
        let (x, y) = (point["x"].as_i64().unwrap_or_default(), point["y"].as_i64().unwrap_or_default());
        let click = self.backend.click_mouse(x, y, "right", &context("field_scan_turn")).map_err(input_exception)?;
        self.delivered(&click, &click, "turn_click")?;
        self.settle(before.as_deref());
        if !speed_is_zero(latest(&self.o.observe).as_deref()) {
            // The click set the ship moving: stop before scanning.
            let stop_at = self.press("PageDown")?;
            if !self.stopped_after(stop_at) {
                return Err(Exception::runtime("stop_not_observed").into());
            }
        }
        Ok(true)
    }

    fn move_once(&mut self) -> Result<(), Stop> {
        // Live 2026-12-13: one stale image under load ended the run; wait a little for a fresh one.
        let until = monotonic() + 5.0;
        loop {
            let snapshot = latest(&self.o.observe);
            if speed_is_zero(snapshot.as_deref()) && hull_ok_now(snapshot.as_deref()) {
                break;
            }
            if monotonic() >= until || self.canceled() {
                return Err(Exception::runtime("stopped_ship_image_required_before_move").into());
            }
            sleep(0.2);
        }
        // Look all around before moving: up to `max_turns` turns in place, each view scanned
        // (the user, 2026-12-16 in Hatir: rocks all around and the run kept flying off).
        if self.turns < self.o.max_turns && self.turn()? {
            return Ok(());
        }
        // Live: with no heading the ship flew on as it faced, in the middle of a field it had
        // not scanned. No blind moves.
        let Some(heading) = self.heading().filter(truthy_value) else {
            // Live 2026-12-28 in Crucis: four turns to the right left the belt behind the ship, and
            // the run ended on the last view alone. Turn on, all the way round, before giving up.
            if self.turns < self.o.circle_turns && self.turn()? {
                return Ok(());
            }
            return Err(Stop::NoHeading("no_dense_rocks_to_move_toward".into()));
        };
        self.turns = 0;
        let mut leg = Map::new();
        leg.insert("heading".into(), heading.clone());
        leg.insert("travelled_m".into(), float(0.0));
        self.legs.push(leg);
        self.set_leg(float(0.0));
        self.result.insert("final_stop_observed".into(), json!(false));
        self.decide("heading", &[("rocks", heading.get("rocks").cloned().unwrap_or(Value::Null))]);
        self.publish("steering", &[("heading", heading.clone())]);
        self.moving(true);
        self.wait_focus(false)?;
        let (x, y) = (heading["x"].as_i64().unwrap_or_default(), heading["y"].as_i64().unwrap_or_default());
        let pace = self.backend.click_mouse(x, y, "left", &context("field_scan_heading")).map_err(input_exception)?;
        self.delivered(&pace, &pace, "heading_click")?;
        sleep(self.o.turn_seconds); // let the turn start before thrust
        self.publish("moving", &[("heading", heading.clone())]);
        let mut last_at = self.press("PageUp")?;
        self.result.insert("moves".into(), json!(self.result["moves"].as_i64().unwrap() + 1));
        // Add up the distance from each fresh speed reading; brake early enough to coast in.
        let (until, mut reason, mut seen, mut speed, mut travelled) = (monotonic() + self.o.max_move_seconds, None, None, 0.0, 0.0);
        while monotonic() < until && travelled < self.o.max_distance - self.o.brake_margin {
            if self.canceled() {
                reason = Some("cancel_requested");
                break;
            }
            if let Some(current) = latest(&self.o.observe)
                && Some(current.sequence) != seen && current.acquired_at > last_at {
                seen = Some(current.sequence);
                if field(Some(&current), "hull_current").is_some() && !hull_ok_now(Some(&current)) {
                    reason = Some("hull_below_half_while_moving");
                    break;
                }
                if let Some(reading) = number(field(Some(&current), "speed").as_ref()).filter(|r| *r >= 0.0) {
                    speed = reading;
                }
                travelled += speed * (current.acquired_at - last_at);
                self.set_leg(float(travelled));
                last_at = current.acquired_at;
            }
            sleep(0.1);
        }
        self.publish("stopping", &[("heading", heading), ("travelled_m", json!(round_int(travelled)))]);
        let stop_at = self.press("PageDown")?;
        if !self.stopped_after(stop_at) {
            return Err(Exception::runtime("stop_not_observed").into());
        }
        self.set_leg(json!(round_int(travelled)));
        self.result.insert("final_stop_observed".into(), json!(true));
        self.moving(false);
        self.decide("moved", &[("travelled_m", json!(round_int(travelled)))]);
        if let Some(reason) = reason {
            return Err(Exception::runtime(reason).into());
        }
        Ok(())
    }

    fn cycles_done(&self) -> bool {
        self.o.cycles.is_some_and(|limit| self.result["cycles"].as_i64().unwrap() >= limit)
    }

    fn body(&mut self, pass_runner: &mut PassRunner, output: &Path, factory: &DispatcherFactory) -> Result<(), Stop> {
        self.diagnostic.attach(None, None, None, Some(self.backend.clone()), None).map_err(Exception::runtime)?;
        let start = latest(&self.o.observe);
        if !speed_is_zero(start.as_deref()) || !hull_ok_now(start.as_deref()) {
            return Err(Exception::runtime("stopped_ship_with_half_hull_required").into());
        }
        let mut restarts = 0;
        while !self.canceled() && !self.cycles_done() {
            self.publish("scanning", &[]);
            let cycle = self.result["cycles"].as_i64().unwrap() + 1;
            let outcome = pass_runner(&output.join(format!("view-{cycle:03}")))?;
            self.result.insert("cycles".into(), json!(cycle));
            let scan = outcome.get("visible_scan").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let counted = |name: &str| scan.get(name).filter(|v| truthy(Some(v))).and_then(Value::as_i64).unwrap_or(0);
            self.clicks += counted("clicks_sent");
            self.scans += counted("scan_inputs_sent");
            let rows = scan.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut resources = self.result["resources"].as_object().cloned().unwrap_or_default();
            for row in &rows {
                if row.get("status") == Some(&json!("scan_color_observed")) && truthy(row.get("resource")) {
                    let name = py_str(row.get("resource"));
                    let count = resources.get(&name).and_then(Value::as_i64).unwrap_or(0) + 1;
                    resources.insert(name, json!(count));
                }
            }
            self.result.insert("resources".into(), Value::Object(resources));
            let reason = outcome.get("reason").cloned().unwrap_or(Value::Null);
            let mut passes = self.result["passes"].as_array().cloned().unwrap_or_default();
            passes.push(json!({"reason": reason, "clicks": scan.get("clicks_sent").cloned().unwrap_or(Value::Null),
                               "scans": scan.get("scan_inputs_sent").cloned().unwrap_or(Value::Null)}));
            self.result.insert("passes".into(), Value::Array(passes));
            let reason_text = py_str(Some(&reason));
            if reason == json!("cancel_requested") && self.canceled() {
                break; // the player's stop: a normal end, not a failure
            }
            if (RETRY.contains(&reason_text.as_str()) && reason.is_string() || reason_text.contains("not foreground"))
                && restarts < 3 && !self.canceled() {
                // Live: the first pass ended at once (the view still settling after the panel
                // click) and the run moved off without scanning the view.
                restarts += 1;
                self.decide("scan_again", &[("reason", reason.clone())]);
                self.wait_focus(false)?;
                sleep(1.5);
                continue;
            }
            restarts = 0;
            let found = rows.iter().filter(|row| row.get("status") == Some(&json!("scan_color_observed"))).count();
            self.decide("scanned", &[("found", json!(found))]);
            let shutdown_ok = match outcome.get("shutdown").filter(|v| truthy(Some(v))) {
                Some(Value::Object(shutdown)) => shutdown.values().all(|v| truthy(Some(v))),
                _ => true,
            };
            if FATAL.contains(&reason_text.as_str()) && reason.is_string() || !shutdown_ok {
                return Err(Exception::runtime(format!("pass_ended: {reason_text}")).into());
            }
            if self.canceled() || self.cycles_done() {
                break;
            }
            let sent = counted("scan_inputs_sent");
            if sent > 0 {
                // Live 2026-12-14 in Hatir: a pass scanned 13 rocks and the run flew off 1 km
                // with tons of rocks still around. Scan this view again until a pass has
                // nothing left to scan; only then move.
                self.decide("stay", &[("scans", json!(sent))]);
                self.settle(None);
                continue;
            }
            if self.dispatcher.is_none() {
                let dispatcher = factory(self.backend.clone(), Some(Arc::new(RunJournal(self.diagnostic.clone()))))?;
                self.diagnostic.attach_dispatcher(Arc::new(crate::diagnostics::DispatcherDeliveries(dispatcher.clone())));
                self.dispatcher = Some(dispatcher.clone());
                dispatcher.start()?;
            }
            self.move_once()?;
            self.settle(None); // the next pass's baseline needs a still view
        }
        let reason = if self.canceled() { "stopped" } else { "cycle_limit_reached" };
        self.result.insert("state".into(), json!("recorded"));
        self.result.insert("reason".into(), json!(reason));
        Ok(())
    }
}

/// A heading dict is truthy when not empty.
fn truthy_value(value: &Value) -> bool {
    truthy(Some(value))
}

pub fn run_field_scan(output: &Path, mut pass_runner: PassRunner, dispatcher_factory: &DispatcherFactory,
                      options: FieldScanOptions) -> Result<Map<String, Value>, Exception> {
    let o = &options;
    if o.scope != "native" && o.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    if !(0.0 < o.brake_margin && o.brake_margin < o.max_distance && o.max_distance <= 1000.0) {
        return Err(Exception::value("max_distance"));
    }
    if o.cycles.is_some_and(|c| c < 1) {
        return Err(Exception::value("cycles"));
    }
    let cancel_path = resolve(&o.cancel_file);
    let mut configuration = o.configuration.as_object().cloned().unwrap_or_default();
    for (k, v) in [("max_distance", float(o.max_distance)), ("brake_margin", float(o.brake_margin)),
                   ("max_move_seconds", float(o.max_move_seconds)), ("stop_timeout", float(o.stop_timeout)),
                   ("cycles", json!(o.cycles)), ("cancel_file", json!(cancel_path.display().to_string()))] {
        configuration.insert(k.into(), v);
    }
    let diagnostic = DiagnosticRun::new(&output.join("moves"), &format!("{}_field_scan", o.scope), &Value::Object(configuration),
        Settings { frame_capacity: 1, max_frames: Some(1), ..Settings::default() }).map_err(Exception::runtime)?;
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: format!("field-scan-{}", diagnostic.journal.run_id), layout_id: o.profile.clone(),
        width: o.frame_size.0 as i64, height: o.frame_size.1 as i64,
        journal: Some(Arc::new(RunJournal(diagnostic.clone()))), ..BackendOptions::default()
    }).map_err(|e| Exception::value(e.0))?);
    if let Some(state) = &o.moving_state {
        state.store(false, Ordering::SeqCst);
    }
    // Steer and thrust only on a fresh image with at least half the hull; the stop key is
    // cleanup and always goes.
    let (observe, guarded_cancel) = (o.observe.clone(), cancel_path.clone());
    backend.set_delivery_contract(Arc::new(move |record: &ActionRecord| {
        record.key.as_deref() == Some("PageDown")
            || ((record.key.as_deref() == Some("PageUp") || record.kind == "mouse_click") && !cancel_exists(&guarded_cancel)
                && hull_ok_now(latest(&observe).as_deref()))
    }), None).map_err(Exception::runtime)?;
    let mut result = Map::new();
    for (k, v) in [("state", json!("blocked")), ("reason", json!("not_started")), ("cycles", json!(0)), ("moves", json!(0)),
                   ("passes", json!([])), ("legs", json!([])), ("resources", json!({})), ("final_stop_observed", json!(true)),
                   ("loop", Value::Null), ("unverified", json!(["scan_effect", "resource_quantity", "flight_corridor"]))] {
        result.insert(k.into(), v);
    }
    let mut run = Run { o, cancel_path, diagnostic: diagnostic.clone(), backend: backend.clone(), dispatcher: None, result,
                        legs: Vec::new(), clicks: 0, scans: 0, turns: 0, decisions: VecDeque::new() };
    let mut error: Option<String> = None;
    match run.body(&mut pass_runner, output, dispatcher_factory) {
        Ok(()) => {}
        Err(Stop::NoHeading(reason)) => {
            run.result.insert("state".into(), json!("recorded"));
            run.result.insert("reason".into(), json!(reason));
        }
        Err(Stop::Failed(exc)) => {
            error = Some(exc.described());
            run.result.insert("state".into(), json!("blocked"));
            run.result.insert("reason".into(), json!(exc.described()));
        }
    }
    let mut shutdown = Map::new();
    match run.dispatcher.clone() {
        Some(dispatcher) => {
            if run.result["final_stop_observed"] != json!(true) {
                let _ = run.press("PageDown"); // never leave the ship flying (it waits for the game to be in front)
            }
            match dispatcher.stop(2.0) {
                Ok(stopped) => {
                    shutdown.insert("dispatcher".into(), json!(stopped));
                }
                Err(exc) => {
                    shutdown.insert("dispatcher".into(), json!(false));
                    error.get_or_insert(format!("dispatcher_stop_failure: {}", exc.described()));
                }
            }
        }
        None => {
            shutdown.insert("dispatcher".into(), json!(true));
        }
    }
    backend.cancel("field_scan_finished");
    backend.flush_journal();
    shutdown.insert("input_idle".into(), json!(backend.pending_requests() == 0 && backend.held_keys().is_empty()));
    // Each pass owns and closes its own.
    shutdown.insert("recognition".into(), json!(true));
    shutdown.insert("source".into(), json!(true));
    let canceled = run.canceled();
    run.result.insert("clicks".into(), json!(run.clicks));
    run.result.insert("scans".into(), json!(run.scans));
    run.result.insert("cancel_requested".into(), json!(canceled));
    let reason = run.result["reason"].clone();
    run.decide("ended", &[("reason", reason.clone())]);
    run.publish("ended", &[("reason", reason)]);
    let result = run.result;
    let mut report = diagnostic.close(&shutdown, &Value::Object(result.clone()), error.as_deref(), 2.0).map_err(Exception::runtime)?;
    report["result"] = Value::Object(result.clone());
    write_json(&diagnostic.directory.join("report.json"), &report).map_err(Exception::runtime)?;
    let mut out = result;
    out.insert("run_id".into(), json!(diagnostic.journal.run_id));
    out.insert("shutdown".into(), Value::Object(shutdown));
    out.insert("complete_diagnostics".into(), report["complete_diagnostics"].clone());
    Ok(out)
}
