//! Programs: Wingman modes written as state machines on top of the ship layer (`program.py`).
//!
//! A `Program` names its states; `state(name, ship)` runs one and returns the next state's
//! name, or None to end the run. `run_program` owns everything a run needs around that: the
//! diagnostic run (trace, status), the input backend and native dispatcher, the stop file,
//! cleanup (`Program::cleanup`, then the dispatcher), and the report. Between states it publishes
//! the current state as the panel's `loop.step`, with the program's latest decisions, so the
//! decision graph follows the machine.
//!
//! Programs keep their own counters in the shared `result` and their recent choices via
//! `decide(kind, detail)` (newest last, 12 kept). `trace(event)` submits detailed evidence to
//! the run's diagnostic journal without adding it to the panel.
//!
//! Deviations: the state shared with the ship's waits (result, decisions, step) is `Core`, an
//! Arc the program and the ship's `on_wait` both hold; a wait's publish (waiting_for_game_focus)
//! shows the loop fields the program last published (Python called `program.loop()` again).
//! Programs return their errors (Python raised them); `getattr(program, "state_" + name)` is
//! `Program::state`. A capture taken inside the reward log's own switch or summary is read by
//! that call only (Python read it twice, the second time as nothing new).

use crate::combat_log::RewardLog;
use crate::diagnostics::{self, Deliveries, DiagnosticRun, InputRequests, Settings};
use crate::event_log;
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::input::{ActionRecord, BackendOptions, RecordingInputBackend};
use crate::manual_assist::HULL_FLOOR;
use crate::pyjson::{self, round_to};
use crate::ship::{Dispatcher, Frame, Guard, Observe, Ship, ShipOptions};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

type Publisher = Arc<dyn Fn(&str, &Value) + Send + Sync>;
type Tracer = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

struct CoreState {
    decisions: VecDeque<Value>,
    journal: Option<PathBuf>, // timeline.jsonl in the run folder: every decision, for the stats history
    step: Option<String>,
    loop_fields: Map<String, Value>,
    publish: Option<Publisher>,
    trace: Option<Tracer>,
}

/// A program's state shared with the run around it: `result`, the decisions, the step.
#[derive(Clone)]
pub struct Core {
    pub name: &'static str,
    result: Arc<Mutex<Map<String, Value>>>,
    state: Arc<Mutex<CoreState>>,
}

impl Core {
    pub fn new(name: &'static str) -> Self {
        let mut result = Map::new();
        result.insert("state".into(), json!("blocked"));
        result.insert("reason".into(), json!("not_started"));
        result.insert("loop".into(), Value::Null);
        Core { name, result: Arc::new(Mutex::new(result)), state: Arc::new(Mutex::new(CoreState {
            decisions: VecDeque::new(), journal: None, step: None, loop_fields: Map::new(), publish: None, trace: None })) }
    }

    /// `self.result`; drop the guard before calling `decide` or `publish`.
    pub fn result(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.result.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn state(&self) -> MutexGuard<'_, CoreState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `result.update(pairs)`.
    pub fn update(&self, pairs: Vec<(&str, Value)>) {
        let mut result = self.result();
        for (key, value) in pairs {
            result.insert(key.into(), value);
        }
    }

    pub fn get(&self, key: &str) -> Value {
        self.result().get(key).cloned().unwrap_or(Value::Null)
    }

    pub fn step(&self) -> Option<String> {
        self.state().step.clone()
    }

    pub fn decisions(&self) -> Vec<Value> {
        self.state().decisions.iter().cloned().collect()
    }

    pub fn decide(&self, kind: &str, detail: Vec<(&str, Value)>) {
        let at = pyjson::float(round_to(wall_clock(), 1));
        let mut row = Map::new();
        row.insert("at".into(), at.clone());
        row.insert("kind".into(), json!(kind));
        let mut logged = Map::new();
        logged.insert("decision".into(), json!(kind));
        let mut line = Map::new();
        line.insert("at".into(), at);
        line.insert("decision".into(), json!(kind));
        for (key, value) in detail {
            row.insert(key.into(), value.clone());
            logged.insert(key.into(), value.clone());
            line.insert(key.into(), value);
        }
        let journal = {
            let mut state = self.state();
            state.decisions.push_back(Value::Object(row));
            if state.decisions.len() > 12 {
                state.decisions.pop_front();
            }
            state.journal.clone()
        };
        event_log::emit(self.name, "decision", None, Value::Object(logged));
        if let Some(journal) = journal {
            // The panel keeps the latest 12; the history (stats.py) needs them all.
            use std::io::Write;
            if let Ok(text) = pyjson::dumps(&Value::Object(line), pyjson::DEFAULT)
                && let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(&journal) {
                let _ = out.write_all((text + "\n").as_bytes());
            }
        }
    }

    /// The loop fields the next publish shows (`Program::loop_fields`).
    pub fn set_loop(&self, fields: Map<String, Value>) {
        self.state().loop_fields = fields;
    }

    pub fn publish(&self, step: Option<&str>, extra: Vec<(&str, Value)>) {
        let (previous, publisher, payload, current) = {
            let mut state = self.state();
            let previous = state.step.clone();
            if let Some(step) = step.filter(|s| !s.is_empty()) {
                state.step = Some(step.to_string());
            }
            let mut payload = Map::new();
            payload.insert("step".into(), json!(state.step));
            payload.insert("decisions".into(), Value::Array(state.decisions.iter().cloned().collect()));
            for (key, value) in &state.loop_fields {
                payload.insert(key.clone(), value.clone());
            }
            for (key, value) in &extra {
                payload.insert(key.to_string(), value.clone());
            }
            (previous, state.publish.clone(), Value::Object(payload), state.step.clone())
        };
        if let Some(step) = step.filter(|s| !s.is_empty() && Some(*s) != previous.as_deref()) {
            // State machine transitions and waits (waiting_for_game_focus), once per change.
            let mut detail = Map::new();
            detail.insert("state".into(), json!(step));
            detail.insert("previous".into(), json!(previous));
            for (key, value) in &extra {
                detail.insert(key.to_string(), value.clone());
            }
            event_log::emit(self.name, "state", None, Value::Object(detail));
        }
        self.result().insert("loop".into(), payload.clone());
        if let Some(publisher) = publisher {
            publisher(current.as_deref().unwrap_or(""), &payload);
        }
    }

    /// Detailed evidence for the run's diagnostic journal.
    pub fn trace(&self, event: &Value) -> bool {
        let tracer = self.state().trace.clone();
        tracer.is_some_and(|trace| trace(event))
    }
}

fn wall_clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// A Wingman mode as a state machine.
pub trait Program: Send {
    fn core(&self) -> &Core;
    fn initial(&self) -> &'static str {
        "start"
    }
    /// Inputs need this share of the hull (Ship gate).
    fn hull_floor(&self) -> f64 {
        HULL_FLOOR
    }
    /// End the run when the own hull stays unread (HudWatch); off where docking hides it.
    fn hud_watch(&self) -> bool {
        true
    }
    /// Extra panel fields for the current state (counters, limits).
    fn loop_fields(&self) -> Map<String, Value> {
        Map::new()
    }
    /// Checks before the first input; an error refuses the run.
    fn begin(&mut self, _ship: &Arc<Ship>) -> Result<(), Exception> {
        Ok(())
    }
    /// Switch off whatever the program switched on (keys in ship's cleanup keys pass any gate).
    fn cleanup(&mut self, _ship: &Arc<Ship>) -> Result<(), Exception> {
        Ok(())
    }
    /// Final result fields.
    fn finish(&mut self, _ship: &Arc<Ship>) -> Vec<(String, Value)> {
        Vec::new()
    }
    /// `state_<name>(ship)`: the next state, or None to end the run.
    fn state(&mut self, name: &str, ship: &Arc<Ship>) -> Result<Option<String>, Exception>;

    fn decide(&self, kind: &str, detail: Vec<(&str, Value)>) {
        self.core().decide(kind, detail);
    }

    fn publish(&self, step: Option<&str>, extra: Vec<(&str, Value)>) {
        self.core().set_loop(self.loop_fields());
        self.core().publish(step, extra);
    }
}

/// Who asked the run to stop, as the stop request wrote it ("explicit stop: panel switch"),
/// or None: live, two farm runs ended "stopped" and nobody knew why.
pub fn stopped_by(cancel_path: &Path) -> Option<String> {
    let text = std::fs::read(cancel_path).ok()?;
    let text = String::from_utf8(text).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

pub type DispatcherFactory = Box<dyn FnOnce(Arc<RecordingInputBackend>, Arc<DiagnosticRun>) -> Result<Arc<dyn Dispatcher>, Exception> + Send>;

/// `run_program(...)`'s keyword arguments, with Python's defaults.
pub struct RunOptions {
    pub dispatcher_factory: DispatcherFactory,
    pub observe: Observe,
    pub frame: Frame,
    pub configuration: Map<String, Value>,
    pub profile: String,
    pub frame_size: (i64, i64),
    pub cancel_file: PathBuf,
    pub scope: String,
    pub focused: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub focus_wait: f64,
    pub delivery_timeout: f64,
    pub guard: Option<Guard>,
    pub max_frames: u64,
}

impl RunOptions {
    pub fn new(dispatcher_factory: DispatcherFactory, observe: Observe, frame: Frame, profile: &str, frame_size: (i64, i64),
               cancel_file: impl Into<PathBuf>) -> Self {
        RunOptions { dispatcher_factory, observe, frame, configuration: Map::new(), profile: profile.into(), frame_size,
                     cancel_file: cancel_file.into(), scope: "native".into(), focused: None, focus_wait: 300.0,
                     delivery_timeout: 1.5, guard: None, max_frames: 1 }
    }
}

struct Requests(Arc<RecordingInputBackend>);

impl InputRequests for Requests {
    fn records(&self) -> Vec<Value> {
        self.0.records().iter().map(ActionRecord::to_value).collect()
    }
    fn pending_requests(&self) -> u64 {
        self.0.pending_requests() as u64
    }
    fn history_stats(&self) -> Value {
        self.0.history_stats()
    }
}

struct Delivered(Arc<dyn Dispatcher>);

impl Deliveries for Delivered {
    fn deliveries(&self) -> Result<Vec<Value>, String> {
        self.0.delivery_values()
    }
}

struct RunJournal(Arc<DiagnosticRun>);

impl crate::input::Journal for RunJournal {
    fn submit(&self, event: Value) -> Result<bool, String> {
        Ok(self.0.submit(&event))
    }
}

fn os_error(error: String) -> Exception {
    match error.split_once(": ") {
        Some((kind, message)) if !kind.contains(' ') => Exception::new(kind, message),
        _ => Exception::value(error),
    }
}

/// Run `program` to its end; its result with the run id, the shutdown and the diagnostics'
/// completeness. An error only for options refused before anything starts (scope, the run folder).
pub fn run_program(program: &mut dyn Program, output: &Path, options: RunOptions) -> Result<Map<String, Value>, Exception> {
    if options.scope != "native" && options.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    let core = program.core().clone();
    let name = core.name;
    let cancel_path = crate::ship::resolve(&options.cancel_file);
    let rewards = Arc::new(Mutex::new(RewardLog::new(output, 0.5)));
    let tapped: Frame = {
        let (rewards, frame) = (rewards.clone(), options.frame.clone());
        Arc::new(move || {
            let taken = crate::clock::monotonic();
            let image = frame()?;
            // Inside the log's own switch or summary the log is busy: that capture is read there.
            if let Ok(mut log) = rewards.try_lock() {
                log.offer(Some(&image), taken);
            }
            Ok(image)
        })
    };
    let mut configuration = options.configuration.clone();
    configuration.insert("program".into(), json!(name));
    configuration.insert("cancel_file".into(), json!(cancel_path.display().to_string()));
    let settings = Settings { frame_capacity: 1, max_frames: Some(options.max_frames), ..Settings::default() };
    let diagnostic = DiagnosticRun::new(&output.join(name), &format!("{}_{name}", options.scope), &Value::Object(configuration), settings)
        .map_err(os_error)?;
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: format!("{name}-{}", diagnostic.journal.run_id), layout_id: options.profile.clone(),
        width: options.frame_size.0, height: options.frame_size.1,
        journal: Some(Arc::new(RunJournal(diagnostic.clone()))), ..BackendOptions::default() }).map_err(|e| Exception::value(e.0))?);
    {
        let run = diagnostic.clone();
        let publish: Publisher = Arc::new(move |step: &str, payload: &Value| {
            run.update_execution(Update { phase: Some(step.into()), loop_step: Some(payload.clone()), progress: Some(step.into()),
                processing: Some(name.into()), waiting_for: Some(step.into()),
                expected_next_step: Some("stop with F8 or the panel".into()), ..Update::default() });
        });
        let run = diagnostic.clone();
        let mut state = core.state();
        state.publish = Some(publish);
        state.journal = Some(diagnostic.directory.join("timeline.jsonl"));
        state.trace = Some(Arc::new(move |event: &Value| run.submit(event)));
    }
    let mut ship_options = ShipOptions::new(options.observe.clone(), tapped.clone(), cancel_path.clone());
    ship_options.focused = options.focused.clone();
    ship_options.focus_wait = options.focus_wait;
    ship_options.delivery_timeout = options.delivery_timeout;
    let waiting = core.clone();
    ship_options.on_wait = Some(Arc::new(move |reason: &str| waiting.publish(Some(reason), Vec::new())));
    ship_options.guard = options.guard.clone();
    ship_options.hull_floor = program.hull_floor();
    let ship = Arc::new(Ship::new(backend.clone(), ship_options)?);
    let mut shutdown = Map::new();
    let mut error: Option<String> = None;
    let attempt = (|| -> Result<(), Exception> {
        diagnostic.attach(None, None, None, Some(Arc::new(Requests(backend.clone()))), None).map_err(Exception::runtime)?;
        program.begin(&ship)?;
        let dispatcher = (options.dispatcher_factory)(backend.clone(), diagnostic.clone())?;
        ship.set_dispatcher(Some(dispatcher.clone()));
        diagnostic.attach_dispatcher(Arc::new(Delivered(dispatcher.clone())));
        dispatcher.start()?;
        // The sector off the top bar, for the stats per spot (stats.py): Bonamist, Spectris
        // and Gemino farm runs are all spectris_farm.
        let sector = ship.capture(30.0).ok().and_then(|image| crate::sector::read_sector(&image, None));
        core.update(vec![("sector", json!(sector))]);
        {
            let mut capture = || ship.capture(30.0).map(Some).map_err(|e| e.described());
            let clicker = ship.clone();
            let click: crate::combat_log::Click = Box::new(move |x, y| {
                clicker.click(x, y, "combat_log_tab", "left").map(|_| ()).map_err(|e| e.described())
            });
            rewards.lock().unwrap_or_else(|e| e.into_inner()).switch(&mut capture, click, 0.5);
        }
        let mut state = Some(program.initial().to_string());
        while let Some(current) = state.clone() {
            if ship.canceled() {
                break;
            }
            // Docked there is no HUD: a program that docks keeps its own timeouts instead.
            let lost = if program.hud_watch() { ship.game_lost() } else { None };
            if let Some(lost) = lost {
                // The game is gone (disconnected, or no HUD for a minute): an auto stop with its cause.
                program.decide("game_lost", vec![("reason", json!(lost))]);
                core.update(vec![("state", json!("recorded")), ("reason", json!(lost))]);
                break;
            }
            program.publish(Some(&current), Vec::new());
            state = program.state(&current, &ship)?;
        }
        if core.get("reason") == json!("not_started") {
            let reason = if ship.canceled() { "stopped" } else { "finished" };
            core.update(vec![("state", json!("recorded")), ("reason", json!(reason))]);
        }
        Ok(())
    })();
    if let Err(exc) = attempt {
        let described = exc.described();
        core.update(vec![("state", json!("blocked")), ("reason", json!(described))]);
        error = Some(described);
        event_log::error(name, "error", &exc, None, json!({"state": core.step()}));
    }
    if let Some(dispatcher) = ship.dispatcher() {
        if let Err(exc) = program.cleanup(&ship) {
            error = error.or_else(|| Some(format!("cleanup_failure: {}", exc.described())));
            event_log::error(name, "cleanup_error", &exc, None, Value::Null);
        }
        match dispatcher.stop(2.0) {
            Ok(stopped) => {
                shutdown.insert("dispatcher".into(), json!(stopped));
            }
            Err(exc) => {
                shutdown.insert("dispatcher".into(), json!(false));
                error = error.or_else(|| Some(format!("dispatcher_stop_failure: {}", exc.described())));
            }
        }
    } else {
        shutdown.insert("dispatcher".into(), json!(true));
    }
    backend.cancel(&format!("{name}_finished"));
    backend.flush_journal();
    shutdown.insert("input_idle".into(), json!(backend.pending_requests() == 0 && backend.held_keys().is_empty()));
    shutdown.insert("recognition".into(), json!(true)); // the observation feed belongs to the session
    shutdown.insert("source".into(), json!(true));
    let finished = program.finish(&ship);
    let summary = {
        let mut capture = || (options.frame)().map(Some).map_err(|e| e.described());
        rewards.lock().unwrap_or_else(|e| e.into_inner()).summary(Some(&mut capture))
    };
    {
        let mut result = core.result();
        for (key, value) in finished {
            result.insert(key, value);
        }
        result.insert("rewards".into(), summary);
        result.insert("cancel_requested".into(), json!(ship.canceled()));
        result.insert("stopped_by".into(), json!(stopped_by(&cancel_path)));
    }
    let reason = core.get("reason");
    program.decide("ended", vec![("reason", reason.clone())]);
    program.publish(Some("ended"), vec![("reason", reason)]);
    let result = Value::Object(core.result().clone());
    let mut report = diagnostic.close(&shutdown, &result, error.as_deref(), 2.0).map_err(os_error)?;
    report["result"] = result.clone();
    diagnostics::write_json(&diagnostic.directory.join("report.json"), &report).map_err(os_error)?;
    let mut out = result.as_object().cloned().unwrap_or_default();
    out.insert("run_id".into(), json!(diagnostic.journal.run_id));
    out.insert("shutdown".into(), Value::Object(shutdown));
    out.insert("complete_diagnostics".into(), report.get("complete_diagnostics").cloned().unwrap_or(Value::Null));
    Ok(out)
}
