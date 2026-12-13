//! Replays dashboard/parity/mining.py's tapes through the Rust `run_mining`: every call the run
//! makes across its edge (clock, snapshots, frames, image readers, reward log, scan passes, focus,
//! the panel's toggles, slot reads) must come in Python's order with Python's arguments, and gets
//! Python's recorded answer back. The run's inputs (with their virtual times and outcomes), its
//! timeline, its event-log rows and its result must then equal Python's.

use bsgo::combat_log::{Capture, RewardLine};
use bsgo::exception::Exception;
use bsgo::input::RecordingInputBackend;
use bsgo::mining::{run_mining, MiningOptions, PassRequest, Rewards, World};
use bsgo::native_input::DeliveryRecord;
type Box4 = (i64, i64, i64, i64);
use bsgo::ship::Dispatcher;
use bsgo::spectris_vision::{Colour, Marker};
use bsgo::state::{FieldValue, Snapshot};
use bsgo::visible_scan_vision::ScannedRock;
use bsgo::weapon_slots::SlotState;
use image::{Rgb, RgbImage};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

const FRAME_COST: f64 = 0.125;
const EPOCH: f64 = 1_800_000_000.0;
const SIZE: (u32, u32) = (2560, 1440);

struct Tape {
    name: String,
    calls: Vec<Value>,
    at: usize,
    now: f64,
    cancel_file: PathBuf,
    snapshots: Vec<Value>,
    inputs: Vec<Value>,
}

impl Tape {
    /// The next recorded call, which must be `name` with `args`; its answer.
    fn next(&mut self, name: &str, args: Value) -> Value {
        let call = self.calls.get(self.at).cloned()
            .unwrap_or_else(|| panic!("{}: call {} {name} {args} past the tape's end", self.name, self.at));
        if call[0] != name || !same(&call[1], &args) {
            let from = self.at.saturating_sub(6);
            let before: Vec<String> = self.calls[from..self.at].iter().map(Value::to_string).collect();
            panic!("{}: call {} differs\n python: {call}\n   rust: [{name:?}, {args}]\n before:\n  {}", self.name, self.at,
                   before.join("\n  "));
        }
        self.at += 1;
        if self.calls.get(self.at).is_some_and(|c| c[0] == "cancel") {
            std::fs::write(&self.cancel_file, "stopped by the test").unwrap();
            self.at += 1;
        }
        call[2].clone()
    }
}

/// Arguments compare as Python saw them: an int and the same float are one number.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

type Shared = Arc<Mutex<Tape>>;

fn fid(image: &RgbImage) -> Value {
    let Rgb([r, g, b]) = *image.get_pixel(0, 0);
    json!((r as u64) << 16 | (g as u64) << 8 | b as u64)
}

fn ofid(image: Option<&RgbImage>) -> Value {
    image.map_or(Value::Null, fid)
}

fn image(number: u64) -> RgbImage {
    let mut image = RgbImage::new(SIZE.0, SIZE.1);
    image.put_pixel(0, 0, Rgb([(number >> 16) as u8, (number >> 8) as u8, number as u8]));
    image
}

fn point(value: &Value) -> Option<(i64, i64)> {
    value.as_array().map(|p| (p[0].as_i64().unwrap(), p[1].as_i64().unwrap()))
}

fn raised(answer: &Value) -> Option<Exception> {
    let text = answer.get("raise")?.as_str()?;
    let (kind, message) = text.split_once(": ").unwrap();
    Some(Exception::new(kind, message))
}

fn plain_point(point: Option<(i64, i64)>) -> Value {
    point.map_or(Value::Null, |(x, y)| json!([x, y]))
}

fn text(bytes: Option<&[u8]>) -> Value {
    bytes.map_or(Value::Null, |b| json!(String::from_utf8(b.to_vec()).unwrap()))
}

struct TapeWorld(Shared);

impl TapeWorld {
    fn next(&self, name: &str, args: Value) -> Value {
        self.0.lock().unwrap().next(name, args)
    }
}

impl World for TapeWorld {
    fn monotonic(&self) -> f64 {
        self.0.lock().unwrap().now
    }
    fn time(&self) -> f64 {
        EPOCH + self.0.lock().unwrap().now
    }
    fn sleep(&self, seconds: f64) {
        self.0.lock().unwrap().now += seconds;
    }
    fn read_sector(&self, image: &RgbImage) -> Option<String> {
        self.next("read_sector", json!([fid(image)])).as_str().map(String::from)
    }
    fn read_selected_marker(&self, image: &RgbImage, hud_scale: Option<f64>) -> Option<Box4> {
        let found = self.next("read_selected_marker", json!([fid(image), hud_scale]));
        found.as_array().map(|b| (b[0].as_i64().unwrap(), b[1].as_i64().unwrap(), b[2].as_i64().unwrap(), b[3].as_i64().unwrap()))
    }
    fn enemy_markers(&self, image: &RgbImage, scale: f64) -> Vec<Marker> {
        let rows = self.next("enemy_markers", json!([fid(image), scale]));
        rows.as_array().unwrap().iter().map(|row| Marker {
            x: row["x"].as_i64().unwrap(), y: row["y"].as_i64().unwrap(), distance: row["distance"].as_i64().unwrap(),
            colour: match row["colour"].as_str() {
                Some("blue") => Some(Colour::Blue),
                Some("yellow") => Some(Colour::Yellow),
                Some("red") => Some(Colour::Red),
                _ => None,
            },
            label: None,
        }).collect()
    }
    fn rammed(&self, image: &RgbImage, scale: f64) -> bool {
        self.next("rammed", json!([fid(image), scale])).as_bool().unwrap()
    }
    fn dialog_shown(&self, image: &RgbImage, scale: f64) -> bool {
        self.next("dialog_shown", json!([fid(image), scale])).as_bool().unwrap()
    }
    fn map_shown(&self, image: Option<&RgbImage>) -> bool {
        self.next("map_shown", json!([ofid(image)])).as_bool().unwrap()
    }
    fn sector_point(&self, image: Option<&RgbImage>, sector: Option<&str>) -> Option<(i64, i64)> {
        point(&self.next("sector_point", json!([ofid(image), sector])))
    }
    fn card_shown(&self, card: Option<&RgbImage>, at: Option<(i64, i64)>, scale: Option<f64>) -> bool {
        self.next("card_shown", json!([ofid(card), plain_point(at), scale])).as_bool().unwrap()
    }
    fn beacon_point(&self, card: Option<&RgbImage>, at: Option<(i64, i64)>, scale: Option<f64>) -> Option<(i64, i64)> {
        point(&self.next("beacon_point", json!([ofid(card), plain_point(at), scale])))
    }
    fn docked(&self, image: Option<&RgbImage>) -> bool {
        self.next("docked", json!([ofid(image)])).as_bool().unwrap()
    }
    fn scanned_rocks(&self, image: &RgbImage, resources: &[String]) -> Vec<ScannedRock> {
        let rows = self.next("scanned_rocks", json!([fid(image), resources]));
        rows.as_array().unwrap().iter().map(|row| {
            let b = row["box"].as_array().unwrap();
            ScannedRock {
                x: row["x"].as_i64().unwrap(), y: row["y"].as_i64().unwrap(), area: row["area"].as_i64().unwrap(),
                resource: Box::leak(row["resource"].as_str().unwrap().to_string().into_boxed_str()),
                box_: [b[0].as_i64().unwrap(), b[1].as_i64().unwrap(), b[2].as_i64().unwrap(), b[3].as_i64().unwrap()],
            }
        }).collect()
    }
    fn dense_heading(&self, image: &RgbImage, _choose: &mut dyn FnMut(usize) -> usize) -> Option<Value> {
        Some(self.next("dense_heading", json!([fid(image)]))).filter(|v| !v.is_null())
    }
    fn turn_point(&self, image: &RgbImage) -> Option<Value> {
        Some(self.next("turn_point", json!([fid(image)]))).filter(|v| !v.is_null())
    }
    fn pitch_point(&self, image: &RgbImage, up: bool) -> Option<Value> {
        Some(self.next("pitch_point", json!([fid(image), up]))).filter(|v| !v.is_null())
    }
    fn darkest_turn_point(&self, image: &RgbImage) -> Option<Value> {
        Some(self.next("darkest_turn_point", json!([fid(image)]))).filter(|v| !v.is_null())
    }
    fn view_fingerprint(&self, image: Option<&RgbImage>) -> Option<Vec<u8>> {
        self.next("view_fingerprint", json!([ofid(image)])).as_str().map(|s| s.as_bytes().to_vec())
    }
    fn same_view(&self, first: Option<&[u8]>, current: Option<&[u8]>) -> bool {
        self.next("same_view", json!([text(first), text(current)])).as_bool().unwrap()
    }
    fn too_bright(&self, image: &RgbImage) -> bool {
        self.next("too_bright", json!([fid(image)])).as_bool().unwrap()
    }
    fn view_brightness(&self, image: &RgbImage) -> i64 {
        self.next("view_brightness", json!([fid(image)])).as_i64().unwrap()
    }
    fn card_brightness(&self, image: &RgbImage) -> i64 {
        self.next("card_brightness", json!([fid(image)])).as_i64().unwrap()
    }
    fn rewards(&self, _directory: &Path) -> Box<dyn Rewards> {
        Box::new(TapeRewards { tape: self.0.clone(), pending: false })
    }
}

struct TapeRewards {
    tape: Shared,
    pending: bool,
}

impl TapeRewards {
    fn next(&self, name: &str, args: Value) -> Value {
        self.tape.lock().unwrap().next(name, args)
    }

    fn raised(&self, name: &str, error: &str) {
        self.next(name, json!([{"raise": error}]));
    }
}

impl Rewards for TapeRewards {
    fn offer(&mut self, image: Option<&RgbImage>, taken: f64) {
        self.next("offer", json!([ofid(image), taken]));
    }
    fn see(&mut self, image: &RgbImage) {
        self.next("see", json!([fid(image)]));
    }
    fn claim(&mut self, item: &str) -> Option<RewardLine> {
        let line = self.next("claim", json!([item]));
        line.as_object().map(|line| RewardLine { amount: line["amount"].as_i64().unwrap(),
            item: line["item"].as_str().map(String::from), top: 0, bottom: 0, seen: None })
    }
    fn switch_read(&mut self, first: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        let image = match first {
            Ok(image) => image,
            Err(error) => {
                self.raised("switch", &error);
                return None;
            }
        };
        let answer = self.next("switch", json!([ofid(image.as_ref())]));
        self.pending = answer["pending"].as_bool().unwrap();
        point(&answer["click"])
    }
    fn switch_clicked(&mut self, clicked: Result<(), String>) -> bool {
        match clicked {
            Ok(()) => true,
            Err(error) => {
                self.raised("switched", &error);
                false
            }
        }
    }
    fn settle(&mut self) {}
    fn switch_done(&mut self, second: Result<Option<RgbImage>, String>) {
        match second {
            Ok(image) => {
                self.next("switched", json!([ofid(image.as_ref())]));
            }
            Err(error) => self.raised("switched", &error),
        }
    }
    fn pending(&self) -> bool {
        self.pending
    }
    fn ensure_read(&mut self, image: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        let image = match image {
            Ok(image) => image,
            Err(error) => {
                self.raised("ensure", &error);
                return None;
            }
        };
        let answer = self.next("ensure", json!([ofid(image.as_ref())]));
        self.pending = answer["pending"].as_bool().unwrap();
        point(&answer["click"])
    }
    fn ensure_clicked(&mut self, clicked: Result<(), String>) {
        if let Err(error) = clicked {
            self.raised("ensure_click", &error);
        }
    }
    fn summary(&mut self, frame: Option<Capture>) -> Value {
        match frame.map(|capture| capture()) {
            None => self.next("summary", json!([null])),
            Some(Ok(image)) => self.next("summary", json!([ofid(image.as_ref())])),
            Some(Err(exc)) => self.next("summary", json!([{"raise": exc}])),
        }
    }
}

/// Delivers what the run's gate allows, on the run's own thread only (the status sampler reads).
struct TapeDispatcher {
    tape: Shared,
    backend: Arc<RecordingInputBackend>,
    thread: ThreadId,
    held: Mutex<BTreeSet<String>>,
    records: Mutex<Vec<DeliveryRecord>>,
    /// The scenario's `stop_raises` and `dispatcher_error_at`.
    stop_raises: bool,
    error_at: Option<f64>,
}

impl Dispatcher for TapeDispatcher {
    fn start(&self) -> Result<(), Exception> {
        Ok(())
    }
    fn stop(&self, _timeout: f64) -> Result<bool, Exception> {
        if self.stop_raises {
            return Err(Exception::runtime("dispatcher_stop_failed"));
        }
        Ok(true)
    }
    fn deliveries(&self) -> Vec<DeliveryRecord> {
        if std::thread::current().id() == self.thread {
            while let Ok(Some(request)) = self.backend.get_action(Some(0.0)) {
                let key = request.key.clone().unwrap_or_default();
                let mut permitted = request.kind == "key_up" && self.held.lock().unwrap().contains(&key);
                permitted = permitted || self.backend.delivery_allowed(&request);
                let outcome = if permitted { "injected" } else { "skipped_dependency" };
                if permitted && request.kind == "key_down" {
                    self.held.lock().unwrap().insert(key);
                } else if permitted && request.kind == "key_up" {
                    self.held.lock().unwrap().remove(&key);
                }
                let now = {
                    let mut tape = self.tape.lock().unwrap();
                    let now = tape.now;
                    tape.inputs.push(json!([request.kind, request.key, request.x, request.y, request.button, request.reason,
                                            outcome, now]));
                    now
                };
                self.records.lock().unwrap().push(DeliveryRecord { request_sequence: Some(request.sequence), at: now,
                    kind: request.kind.clone(), outcome: outcome.into(), requested_count: 1, inserted_count: permitted as i64,
                    extra_info: 0, reason: String::new(), error_code: 0, evidence: "windows_input_stream_insertion".into() });
                self.backend.report_delivery(&request, outcome);
            }
        }
        self.records.lock().unwrap().clone()
    }
    fn error(&self) -> Option<String> {
        let now = self.tape.lock().unwrap().now;
        self.error_at.filter(|at| now >= *at).map(|_| "receiver_failed".to_string())
    }
}

fn snapshot(tape: &Tape, at: f64, index: usize) -> Snapshot {
    let mut fields = IndexMap::new();
    for (name, value) in tape.snapshots[index].as_object().unwrap() {
        fields.insert(name.clone(), FieldValue::new(value.clone(), at).unwrap());
    }
    Snapshot::new(1, 1, 1, at, at, "2560x1440", SIZE, fields)
}

fn options(golden: &Value, tape: &Shared, scratch: &Path) -> MiningOptions {
    let cfg = &golden["config"];
    let observe_tape = tape.clone();
    let observe: bsgo::ship::Observe = Arc::new(move || {
        let mut tape = observe_tape.lock().unwrap();
        let now = tape.now;
        let answer = tape.next("observe", json!([]));
        Ok(answer.as_array().map(|row| {
            assert_eq!(row[0].as_f64().unwrap(), now, "{}: the snapshot's time", tape.name);
            Arc::new(snapshot(&tape, now, row[1].as_u64().unwrap() as usize))
        }))
    });
    let frame_tape = tape.clone();
    let frame: bsgo::npc_fight::FrameFn = Arc::new(move || {
        let mut tape = frame_tape.lock().unwrap();
        tape.now += FRAME_COST;
        let answer = tape.next("frame", json!([]));
        match raised(&answer) {
            Some(exc) => Err(exc),
            None => Ok(Some(image(answer.as_u64().unwrap()))),
        }
    });
    let pass_tape = tape.clone();
    let pass_runner: bsgo::mining::PassRunner = Box::new(move |request: PassRequest<'_>| {
        let answer = pass_tape.lock().unwrap().next("pass", json!([
            request.directory.file_name().unwrap().to_str().unwrap(), request.colour_within, request.skip, request.scan_within]));
        for row in answer["stops"].as_array().unwrap() {
            assert_eq!((request.stop_when)(&row[0]), row[1].as_bool().unwrap(), "stop_when({})", row[0]);
        }
        let now = pass_tape.lock().unwrap().now;
        (request.on_image)(None, now);
        pass_tape.lock().unwrap().now += answer["seconds"].as_f64().unwrap();
        Ok(answer["outcome"].clone())
    });
    let factory_tape = tape.clone();
    let stop_raises = cfg.get("stop_raises").and_then(Value::as_bool) == Some(true);
    let error_at = cfg.get("dispatcher_error_at").and_then(Value::as_f64);
    let factory: bsgo::program::DispatcherFactory = Box::new(move |backend, _diagnostic| {
        Ok(Arc::new(TapeDispatcher { tape: factory_tape, backend, thread: std::thread::current().id(),
            held: Mutex::default(), records: Mutex::default(), stop_raises, error_at }) as Arc<dyn Dispatcher>)
    });
    let resources = cfg.get("resources").and_then(Value::as_array)
        .map_or(vec!["Tylium".into(), "Water".into(), "Titanium".into()],
                |r| r.iter().map(|v| v.as_str().unwrap().to_string()).collect());
    let mut configuration = Map::new();
    configuration.insert("scenario".into(), golden["scenario"].clone());
    let mut options = MiningOptions::new(resources, factory, observe, Some(frame), pass_runner, configuration, "2560x1440", SIZE,
                                         scratch.join("cancel.txt"));
    options.world = Arc::new(TapeWorld(tape.clone()));
    if cfg.get("focus").and_then(Value::as_bool) != Some(false) {
        let t = tape.clone();
        options.focused = Some(Arc::new(move || t.lock().unwrap().next("focused", json!([])).as_bool().unwrap()));
    }
    if cfg.get("resources_now").is_some() {
        let t = tape.clone();
        options.resources_now = Some(Arc::new(move || {
            let answer = t.lock().unwrap().next("resources_now", json!([]));
            if let Some(exc) = raised(&answer) {
                return Err(exc);
            }
            Ok(answer.as_array().map(|names| names.iter().map(|n| n.as_str().unwrap().to_string()).collect()))
        }));
    }
    options.choose = Some(Box::new(|_| 0));
    let t = tape.clone();
    options.read_slots = Some(Arc::new(move |image: &RgbImage, scale: f64| {
        let answer = t.lock().unwrap().next("read_slots", json!([fid(image), scale]));
        answer.as_object().unwrap().iter().map(|(slot, s)| (slot.parse::<u8>().unwrap(), SlotState {
            active: s[0].as_bool().unwrap(), in_arc: s[1].as_bool().unwrap(), reach: s[2].as_bool().unwrap() })).collect::<BTreeMap<_, _>>()
    }));
    for (key, value) in cfg.get("options").and_then(Value::as_object).into_iter().flatten() {
        let f = || value.as_f64().unwrap();
        let i = || value.as_i64().unwrap();
        match key.as_str() {
            "targets" => options.targets = Some(i() as usize),
            "fire_from" => options.fire_from = f(),
            "fire_on" => options.fire_on = f(),
            "stop_at" => options.stop_at = f(),
            "max_target_distance" => options.max_target_distance = f(),
            "stall_seconds" => options.stall_seconds = f(),
            "approach_seconds" => options.approach_seconds = f(),
            "turn_views" => options.turn_views = i(),
            "roam_moves" => options.roam_moves = i(),
            "roam_distance" => options.roam_distance = f(),
            "lost_seconds" => options.lost_seconds = f(),
            "focus_wait" => options.focus_wait = f(),
            "laser_slots" => options.laser_slots = value.as_array().unwrap().iter().map(|s| s.as_u64().unwrap() as u8).collect(),
            "rock_seconds" => options.rock_seconds = f(),
            "brake_at" => options.brake_at = value.as_f64(),
            "scan_while_mining" => options.scan_while_mining = value.as_bool().unwrap(),
            "scan_every" => options.scan_every = f(),
            "galaxy_look" => options.galaxy_look = value.as_bool().unwrap(),
            "max_reaims" => options.max_reaims = i(),
            "dry_seconds" => options.dry_seconds = f(),
            "mend_seconds" => options.mend_seconds = f(),
            "move_ons" => options.move_ons = i(),
            "yellow_resumes" => options.yellow_resumes = i(),
            "cruise_speed" => options.cruise_speed = value.as_f64(),
            "beacon_jumps" => options.beacon_jumps = i(),
            "dialog_seconds" => options.dialog_seconds = f(),
            "clear_wait" => options.clear_wait = f(),
            "retreat_seconds" => options.retreat_seconds = f(),
            "retreat_calm" => options.retreat_calm = f(),
            "hull_drain" => options.hull_drain = f(),
            "hull_drop" => options.hull_drop = f(),
            "move_on_distance" => options.move_on_distance = f(),
            "jump_seconds" => options.jump_seconds = f(),
            "stop_timeout" => options.stop_timeout = f(),
            "turn_clicks" => options.turn_clicks = i(),
            "scope" => options.scope = value.as_str().unwrap().into(),
            other => panic!("option {other} not mapped"),
        }
    }
    options
}

fn replay(path: &Path) {
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let name = golden["scenario"].as_str().unwrap().to_string();
    let scratch = std::env::temp_dir().join(format!("mining-parity-rs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let tape = Arc::new(Mutex::new(Tape { name: name.clone(), calls: golden["tape"].as_array().unwrap().clone(), at: 0,
        now: 1000.0, cancel_file: scratch.join("cancel.txt"), snapshots: golden["snapshots"].as_array().unwrap().clone(),
        inputs: Vec::new() }));
    let events = scratch.join("events.jsonl");
    bsgo::event_log::start(&events);
    let options = options(&golden, &tape, &scratch);
    let result = run_mining(&scratch.join("out"), options);
    bsgo::event_log::stop();
    let tape = tape.lock().unwrap();
    assert_eq!(tape.at, tape.calls.len(), "{name}: the run stopped short of Python's calls; next {}", tape.calls.get(tape.at).unwrap_or(&Value::Null));
    for (i, (rust, python)) in tape.inputs.iter().zip(golden["inputs"].as_array().unwrap()).enumerate() {
        assert!(same(rust, python), "{name}: input {i}\n python: {python}\n   rust: {rust}");
    }
    assert_eq!(tape.inputs.len(), golden["inputs"].as_array().unwrap().len(), "{name}: input count");
    let timeline: Vec<Value> = std::fs::read_to_string(scratch.join("out").join("mining").join("timeline.jsonl"))
        .map(|t| t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()).unwrap_or_default();
    for (i, (rust, python)) in timeline.iter().zip(golden["timeline"].as_array().unwrap()).enumerate() {
        assert_eq!(rust, python, "{name}: timeline row {i}");
    }
    assert_eq!(timeline.len(), golden["timeline"].as_array().unwrap().len(), "{name}: timeline rows");
    let rows: Vec<Value> = (if events.exists() { bsgo::event_log::read(&events) } else { Vec::new() }).into_iter().map(|mut row| {
        let mut detail = row.remove("detail").unwrap();
        detail.as_object_mut().unwrap().remove("traceback");
        json!([row["source"], row["kind"], detail])
    }).collect();
    for (i, (rust, python)) in rows.iter().zip(golden["events"].as_array().unwrap()).enumerate() {
        assert_eq!(rust, python, "{name}: event row {i}");
    }
    assert_eq!(rows.len(), golden["events"].as_array().unwrap().len(), "{name}: event rows");
    match (result, golden["result"].get("raise")) {
        (Err(exc), Some(raised)) => assert_eq!(json!(exc.described()), *raised, "{name}: what run_mining raised"),
        (Ok(mut result), None) => {
            result.remove("run_id");
            result.remove("complete_diagnostics");
            assert_eq!(Value::Object(result), golden["result"], "{name}: result");
        }
        (got, _) => panic!("{name}: run_mining gave {:?}, Python {}", got.map_err(|e| e.described()), golden["result"]),
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// One test: the event log is process-wide, so the scenarios run one after another.
#[test]
fn rust_run_mining_replays_python_tapes() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("goldens").join("mining");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&directory).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    paths.sort();
    assert!(!paths.is_empty());
    let only = std::env::var("MINING_SCENARIO").ok();
    let mut failed = Vec::new();
    for path in paths {
        if only.as_deref().is_some_and(|o| !path.ends_with(format!("{o}.json"))) {
            continue;
        }
        if std::panic::catch_unwind(|| replay(&path)).is_err() {
            bsgo::event_log::stop();
            failed.push(path.file_stem().unwrap().to_string_lossy().into_owned());
        }
    }
    assert!(failed.is_empty(), "scenarios that differ from Python: {failed:?}");
}
