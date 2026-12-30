//! Auto-mine: mine scanned asteroids of the chosen resources, then scan for more (`mining.py`).
//!
//! Per target: find scanned rocks of an enabled resource by their scan colour
//! (visible_scan_vision::scanned_rocks), click one and confirm on the HUD that it is an asteroid,
//! of an enabled resource when the marker colour reads. Within `fire_from` (1.2 km) the ship stays
//! and fires. Farther out (up to `max_target_distance`, 2 km) a right-click on the rock turns the
//! ship to it, PageUp gives full throttle, G goes on at `fire_on` (1 km) while still moving, and
//! PageDown comes when the range minus the coast (v^2 / 2a with a = 2.75 m/s^2, measured live:
//! ~160 m from 30 m/s) reaches `stop_at` (700 m), to end 600-800 m out.
//! Mining is watched by the target's HP; when the asteroid is gone G goes off (G is a toggle that
//! stays on after a kill), and HP not falling for `stall_seconds` gives the target up. Energy is
//! not waited for: it comes back in the breaks.
//! With no target left in view, one visible scan pass scans it out to `scan_reach` (the scanner's
//! 4 km); a view whose wanted rocks all lie past `max_target_distance` flies at once toward the one
//! with the most other wanted rocks around it (transit). Still none and the stopped ship turns in
//! place to the next view (a right-click on empty space at the edge) and does the same there,
//! until it has looked all around (the first view comes back, or `turn_views` turns). Rocks are
//! everywhere, so only then it flies up to `roam_distance` toward a cluster of rocks picked at
//! random (dense_heading) and looks around again (no cluster in view: it pitches up, then down
//! twice, looking all around after each, and only then ends the run). `dry_seconds` without a
//! rock, or `roam_moves` empty moves in a row, try a far rock (transit), then the beacon jump, then
//! a longer move on (`move_on_distance`) toward the densest rocks; `move_ons` such moves in a row
//! without a rock end the run. A turn that does not change the view falls back to that move. A
//! hull below half ends it at once; mining goes on while the hull regenerates. A blue (player)
//! label within `player_range`, a yellow (NPC) one within `platform_range`, or over `hull_drop`
//! hull lost in `hull_window` seconds, ends it too, in a retreat with the lasers off. No flight
//! heads to a place within `platform_range` of a yellow label. A hull drop the combat log puts on
//! an asteroid ("Asteroid deals 2462 damage to you") is a ram, not a threat: the flight under way
//! stops and mining goes on. G off and PageDown are always allowed through, also after a stop
//! request.
//!
//! Python's one function with its nested closures is `Mining`, a struct holding the state the
//! closures shared, with one method per closure under the closure's name; the step order,
//! decisions, reasons, payloads, timings and constants are Python's.
//!
//! Deviations:
//! - Keyword arguments are `MiningOptions`. The clock (`time.monotonic`, `time.time`,
//!   `time.sleep`), the image readers and the reward log are reached through `World`
//!   (`Live` is the game; Python's tests patched the module's globals instead).
//! - A marker is a `spectris_vision::Marker` and a scanned rock a struct; a target, rock or far
//!   row is a struct of the dict's keys (their JSON output keeps Python's keys and order).
//! - `choose(n)` returns the index of the cluster to head for (Python's `random.choice` returned
//!   the cluster); `turn_edge` takes the marker's x and `gap` the marker's x, y and distance.
//! - `weapons_state` / `moving_state` are shared `AtomicBool`s (Python's `{"on": ...}` dicts).
//! - The reward log's `switch` and `ensure` run a step at a time (`RewardLog::switch_read` and on),
//!   the run capturing and clicking between the steps, so that its captures offer to the log as
//!   Python's tapped frame did from inside the call; `summary`'s last look is taken and offered
//!   before the call and handed to it (the same order).
//! - `energy()` is not ported: nothing called it.

use crate::colonial_ships::{NAME_RANGE, ShipName};
use crate::combat_log::{Capture, RewardLine, RewardLog};
use crate::diagnostics::{self, Deliveries, DiagnosticRun, InputRequests, Settings};
use crate::event_log;
use crate::exception::Exception;
use crate::execution_status::Update;
use crate::hud_reader::Box4;
use crate::input::{ActionRecord, BackendOptions, Context, RecordingInputBackend};
use crate::native_input::DELIVERY_SECONDS;
use crate::manual_assist::hull_ok;
use crate::npc_fight::{Check, FrameFn, SlotStatesFn};
use crate::program::{DispatcherFactory, stopped_by};
use crate::pyjson::{float, round_int, round_to};
use crate::ship::{Dispatcher, Observe, input_error};
use crate::spectris_vision::{Colour, Marker};
use crate::state::Snapshot;
use crate::visible_scan_vision::ScannedRock;
use crate::weapon_slots::SlotState;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const RESOURCES: [&str; 3] = ["Tylium", "Water", "Titanium"];
/// Steps after which the ship or camera has moved: a remembered on-screen point no longer holds.
pub const VIEW_MOVES: [&str; 6] = ["turning", "approaching", "roaming", "retreating", "jumping", "dialog_open"];

/// The run's reason when the sector's outpost is destroyed: the controller then jumps home.
pub const OUTPOST_DESTROYED: &str = "outpost_destroyed";

/// A hostile player near, or the hull falling fast: the ship retreats and the run ends.
/// `marker`: the enemy's label {"x", "y", ...} when one was seen, to turn away from.
/// (Python's `Threat(RuntimeError)`: its kind is "Threat".)
#[derive(Debug, Clone, PartialEq)]
pub struct Threat {
    pub reason: String,
    pub marker: Option<Marker>,
}

impl std::fmt::Display for Threat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Threat {}

/// Where a right-click turns the ship away from a marker at `marker_x`, a step at a time: empty
/// sky near the view's edge on the other side (with no marker, the right). A mirror through the
/// view's centre stays in front of the ship: live in Hatir, three retreats that way flew from a
/// platform at 3183 m to 2703 m, then 1416 m, where it fired.
pub fn turn_edge(size: (u32, u32), marker_x: Option<f64>) -> (i64, i64) {
    let (width, height) = (size.0 as f64, size.1 as f64);
    let left = marker_x.is_some_and(|x| x > width / 2.0);
    (round_int(width * if left { 0.22 } else { 0.78 }), round_int(height * 0.37))
}

/// About how far the place `distance` m away toward `point` (image pixels) lies from a marker
/// at `marker` (its label's x, y and distance): the angle between the two from their spacing in
/// an image `view_degrees` wide (a guess, not measured: a narrower view counts places nearer),
/// then the law of cosines.
pub fn gap(size: (u32, u32), point: (f64, f64), distance: f64, marker: (f64, f64, f64), view_degrees: f64) -> f64 {
    let (x, y, far) = marker;
    let angle = view_degrees.to_radians() * (point.0 - x).hypot(point.1 - y) / size.0 as f64;
    (distance * distance + far * far - 2.0 * distance * far * angle.cos()).max(0.0).sqrt()
}

/// What the run does through the reward log (`combat_log.RewardLog`).
pub trait Rewards: Send {
    fn offer(&mut self, image: Option<&RgbImage>, taken: f64);
    fn see(&mut self, image: &RgbImage);
    fn claim(&mut self, item: &str) -> Option<RewardLine>;
    /// RewardLog.switch's steps (combat_log::RewardLog::switch_read and on).
    fn switch_read(&mut self, first: Result<Option<RgbImage>, String>) -> Option<(i64, i64)>;
    fn switch_clicked(&mut self, clicked: Result<(), String>) -> bool;
    /// The wait between the start's click and its capture (the log's own `settle`, on its own clock).
    fn settle(&mut self);
    fn switch_done(&mut self, second: Result<Option<RgbImage>, String>);
    /// Whether `ensure` still has a tab to read (the log's kept click).
    fn pending(&self) -> bool;
    /// RewardLog.ensure's steps, called while `pending`.
    fn ensure_read(&mut self, image: Result<Option<RgbImage>, String>) -> Option<(i64, i64)>;
    fn ensure_clicked(&mut self, clicked: Result<(), String>);
    fn summary(&mut self, frame: Option<Capture>) -> Value;
}

impl Rewards for RewardLog {
    fn offer(&mut self, image: Option<&RgbImage>, taken: f64) {
        RewardLog::offer(self, image, taken)
    }
    fn see(&mut self, image: &RgbImage) {
        RewardLog::see(self, image, None);
    }
    fn claim(&mut self, item: &str) -> Option<RewardLine> {
        RewardLog::claim(self, Some(item), 120.0)
    }
    fn switch_read(&mut self, first: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        RewardLog::switch_read(self, first)
    }
    fn switch_clicked(&mut self, clicked: Result<(), String>) -> bool {
        RewardLog::switch_clicked(self, clicked)
    }
    fn settle(&mut self) {
        std::thread::sleep(std::time::Duration::from_secs_f64(0.5));
    }
    fn switch_done(&mut self, second: Result<Option<RgbImage>, String>) {
        RewardLog::switch_done(self, second)
    }
    fn pending(&self) -> bool {
        self.click
    }
    fn ensure_read(&mut self, image: Result<Option<RgbImage>, String>) -> Option<(i64, i64)> {
        RewardLog::ensure_read(self, image)
    }
    fn ensure_clicked(&mut self, clicked: Result<(), String>) {
        RewardLog::ensure_clicked(self, clicked)
    }
    fn summary(&mut self, frame: Option<Capture>) -> Value {
        RewardLog::summary(self, frame)
    }
}

/// The run's clock, image readers and reward log. `Live`'s are the game's.
pub trait World: Send + Sync {
    fn monotonic(&self) -> f64 {
        crate::clock::monotonic()
    }
    /// `time.time()`.
    fn time(&self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
    }
    fn sleep(&self, seconds: f64) {
        if seconds > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
        }
    }
    fn read_sector(&self, image: &RgbImage) -> Option<String> {
        crate::sector::read_sector(image, None)
    }
    fn outpost_destroyed(&self, image: &RgbImage) -> bool {
        crate::sector::outpost_destroyed(image)
    }
    fn read_selected_marker(&self, image: &RgbImage, hud_scale: Option<f64>) -> Option<Box4> {
        crate::selected_scan_vision::read_selected_marker(image, true, hud_scale).0
    }
    fn enemy_markers(&self, image: &RgbImage, scale: f64) -> Vec<Marker> {
        crate::factions::enemy_markers(image, scale, None)
    }
    /// The name over a blue ship (colonial_ships.rs), None when it cannot be read.
    fn ship_name(&self, image: &RgbImage, scale: f64, marker: &Marker) -> Option<ShipName> {
        crate::colonial_ships::read(image, scale, marker)
    }
    fn rammed(&self, image: &RgbImage, scale: f64) -> bool {
        crate::combat_log::rammed(image, Some(scale))
    }
    fn dialog_shown(&self, image: &RgbImage, scale: f64) -> bool {
        crate::dialogs::dialog_shown(Some(image), Some(scale))
    }
    fn map_shown(&self, image: Option<&RgbImage>) -> bool {
        crate::galaxy_map::map_shown(image)
    }
    fn sector_point(&self, image: Option<&RgbImage>, sector: Option<&str>) -> Option<(i64, i64)> {
        crate::galaxy_map::sector_point(image, sector)
    }
    fn card_shown(&self, card: Option<&RgbImage>, point: Option<(i64, i64)>, scale: Option<f64>) -> bool {
        crate::galaxy_map::card_shown(card, point.map(|(x, y)| (x as f64, y as f64)), scale.unwrap_or(0.0))
    }
    fn beacon_point(&self, card: Option<&RgbImage>, point: Option<(i64, i64)>, scale: Option<f64>) -> Option<(i64, i64)> {
        crate::galaxy_map::beacon_point(card, point.map(|(x, y)| (x as f64, y as f64)), scale.unwrap_or(0.0))
    }
    fn docked(&self, image: Option<&RgbImage>) -> bool {
        crate::station::docked(image, None)
    }
    fn scanned_rocks(&self, image: &RgbImage, resources: &[String]) -> Vec<ScannedRock> {
        let names: Vec<&str> = resources.iter().map(String::as_str).collect();
        crate::visible_scan_vision::scanned_rocks(image, Some(&names), 60)
    }
    fn dense_heading(&self, image: &RgbImage, choose: &mut dyn FnMut(usize) -> usize) -> Option<Value> {
        crate::visible_scan_vision::dense_heading(image, 350.0, 3, Some(choose), false)
    }
    fn turn_point(&self, image: &RgbImage) -> Option<Value> {
        crate::visible_scan_vision::turn_point(image)
    }
    fn pitch_point(&self, image: &RgbImage, up: bool) -> Option<Value> {
        crate::visible_scan_vision::pitch_point(image, up)
    }
    fn darkest_turn_point(&self, image: &RgbImage) -> Option<Value> {
        crate::visible_scan_vision::darkest_turn_point(image)
    }
    fn view_fingerprint(&self, image: Option<&RgbImage>) -> Option<Vec<u8>> {
        image.and_then(crate::visible_scan_vision::view_fingerprint)
    }
    fn same_view(&self, first: Option<&[u8]>, current: Option<&[u8]>) -> bool {
        crate::visible_scan_vision::same_view(first, current)
    }
    fn too_bright(&self, image: &RgbImage) -> bool {
        crate::visible_scan_vision::too_bright(image)
    }
    fn view_brightness(&self, image: &RgbImage) -> i64 {
        crate::visible_scan_vision::view_brightness(image)
    }
    fn card_brightness(&self, image: &RgbImage) -> i64 {
        crate::visible_scan_vision::card_brightness(image)
    }
    /// `RewardLog(output)`.
    fn rewards(&self, directory: &Path) -> Box<dyn Rewards> {
        Box::new(RewardLog::new(directory, 0.5))
    }
}

/// The game itself.
pub struct Live;

impl World for Live {}

/// One scan pass's request (`pass_runner(directory, colour_within=, skip=, scan_within=,
/// stop_when=, on_image=)`).
/// The hooks are owned and thread-safe: the visible scan pass keeps `stop_when` and hands
/// `on_image` to its recognizer.
pub struct PassRequest {
    pub directory: PathBuf,
    pub colour_within: f64,
    pub skip: Vec<Value>,
    pub scan_within: f64,
    pub stop_when: Box<dyn Fn(&Value) -> bool + Send>,
    pub on_image: Arc<dyn Fn(Option<&RgbImage>, f64) + Send + Sync>,
}

pub type PassRunner = Box<dyn FnMut(PassRequest) -> Result<Value, Exception> + Send>;
/// The panel's resource toggles now (`resources_now()`), None for none given.
pub type ResourcesNow = Arc<dyn Fn() -> Result<Option<Vec<String>>, Exception> + Send + Sync>;
pub type Choose = Box<dyn FnMut(usize) -> usize + Send>;
/// Called with each decision's kind as it is taken (live runs keep a frame of it).
pub type OnDecision = Arc<dyn Fn(&str) + Send + Sync>;

/// `run_mining(...)`'s keyword arguments, with Python's defaults.
pub struct MiningOptions {
    pub resources: Vec<String>,
    pub dispatcher_factory: DispatcherFactory,
    pub resources_now: Option<ResourcesNow>,
    pub on_decision: Option<OnDecision>,
    pub observe: Observe,
    pub frame: Option<FrameFn>,
    pub pass_runner: PassRunner,
    pub configuration: Map<String, Value>,
    pub profile: String,
    pub frame_size: (u32, u32),
    pub cancel_file: PathBuf,
    pub scope: String,
    pub targets: Option<usize>,
    pub fire_from: f64,
    pub fire_on: f64,
    pub stop_at: f64,
    pub max_target_distance: f64,
    pub stall_seconds: f64,
    pub approach_seconds: f64,
    pub stop_timeout: f64,
    pub turn_seconds: f64,
    pub deceleration: f64,
    pub roam_distance: f64,
    pub roam_moves: i64,
    pub turn_views: i64,
    pub turn_settle: f64,
    pub lost_seconds: f64,
    pub yield_delay: f64,
    pub focused: Option<Check>,
    pub focus_wait: f64,
    pub delivery_timeout: f64,
    pub weapons_state: Option<Arc<AtomicBool>>,
    pub moving_state: Option<Arc<AtomicBool>>,
    pub choose: Option<Choose>,
    pub hull_drop: f64,
    pub hull_window: f64,
    pub hull_drain: f64,
    pub drain_window: f64,
    pub threat_every: f64,
    pub player_range: f64,
    pub retreat_seconds: f64,
    pub retreat_calm: f64,
    pub close_range: f64,
    pub platform_range: f64,
    pub turn_clicks: i64,
    pub laser_slots: Vec<u8>,
    pub read_slots: Option<SlotStatesFn>,
    pub rock_seconds: f64,
    pub brake_at: Option<f64>,
    pub scan_while_mining: bool,
    pub scan_every: f64,
    pub galaxy_look: bool,
    pub map_settle: f64,
    pub max_reaims: i64,
    pub dry_seconds: f64,
    pub mend_seconds: f64,
    pub move_on_distance: f64,
    pub move_ons: i64,
    pub yellow_resumes: i64,
    pub cruise_speed: Option<f64>,
    pub beacon_jumps: i64,
    pub jump_seconds: f64,
    pub dialog_seconds: f64,
    pub transit_range: f64,
    pub clear_wait: f64,
    pub scan_reach: f64,
    /// Rocks to scan at a spot before one is chosen: passes scan their whole view, the ship
    /// turns for more, and the wanted rock with the most wanted ones around it goes first.
    /// 0: a pass ends on the first wanted rock in range, which is mined at once.
    pub survey: i64,
    /// Stay where the user put the ship: no beacon jumps, moves or long flights (only hops to
    /// wanted rocks within the scanner's reach); a dry spot is waited out for respawns.
    pub in_place: bool,
    pub world: Arc<dyn World>,
}

impl MiningOptions {
    #[allow(clippy::too_many_arguments)]
    pub fn new(resources: Vec<String>, dispatcher_factory: DispatcherFactory, observe: Observe, frame: Option<FrameFn>,
               pass_runner: PassRunner, configuration: Map<String, Value>, profile: &str, frame_size: (u32, u32),
               cancel_file: impl Into<PathBuf>) -> Self {
        MiningOptions {
            resources, dispatcher_factory, resources_now: None, on_decision: None, observe, frame, pass_runner, configuration,
            profile: profile.into(), frame_size, cancel_file: cancel_file.into(), scope: "native".into(), targets: None,
            fire_from: 1200., fire_on: 1000., stop_at: 700., max_target_distance: 2000., stall_seconds: 12.,
            approach_seconds: 120., stop_timeout: 30., turn_seconds: 4., deceleration: 2.75, roam_distance: 1000.,
            roam_moves: 5, turn_views: 8, turn_settle: 8., lost_seconds: 1.5, yield_delay: 1.5, focused: None,
            focus_wait: 300., delivery_timeout: DELIVERY_SECONDS, weapons_state: None, moving_state: None, choose: None,
            hull_drop: 200., hull_window: 4., hull_drain: 400., drain_window: 30., threat_every: 2., player_range: 3000.,
            retreat_seconds: 150., retreat_calm: 8., close_range: 800., platform_range: 2000., turn_clicks: 10,
            laser_slots: Vec::new(), read_slots: None, rock_seconds: 180., brake_at: None, scan_while_mining: true,
            scan_every: 20., galaxy_look: true, map_settle: 2.5, max_reaims: 2, dry_seconds: 300., mend_seconds: 600.,
            move_on_distance: 2500., move_ons: 3, yellow_resumes: 3, cruise_speed: None, beacon_jumps: 20,
            jump_seconds: 45., dialog_seconds: 600., transit_range: 10000., clear_wait: 60., scan_reach: 4000., survey: 0,
            in_place: false, world: Arc::new(Live),
        }
    }
}

/// What raised: a threat (caught on its own) or any other exception.
#[derive(Debug, Clone)]
enum Fault {
    Threat(Threat),
    Error(Exception),
}

impl Fault {
    fn kind(&self) -> &str {
        match self {
            Fault::Threat(_) => "Threat",
            Fault::Error(exc) => &exc.kind,
        }
    }
    fn message(&self) -> String {
        match self {
            Fault::Threat(threat) => threat.reason.clone(),
            Fault::Error(exc) => exc.message.clone(),
        }
    }
    /// `f"{type(exc).__name__}: {exc}"`.
    fn described(&self) -> String {
        format!("{}: {}", self.kind(), self.message())
    }
    /// `except RuntimeError` (Threat and the input errors are RuntimeErrors).
    fn is_runtime(&self) -> bool {
        ["Threat", "RuntimeError", "InputRejected", "InputOverflow"].contains(&self.kind())
    }
}

impl From<Exception> for Fault {
    fn from(exc: Exception) -> Self {
        Fault::Error(exc)
    }
}

type R<T> = Result<T, Fault>;

fn runtime(message: impl Into<String>) -> Fault {
    Fault::Error(Exception::runtime(message))
}

/// `snapshot.fields[name].value` when valid and read on this very image, else None.
fn field(snapshot: Option<&Snapshot>, name: &str) -> Option<Value> {
    let snapshot = snapshot?;
    let value = snapshot.fields.get(name)?;
    (value.valid && value.observed_at == snapshot.acquired_at && !value.value.is_null()).then(|| value.value.clone())
}

/// The value when it is an int or a float (`type(x) in (int, float)`).
fn num(value: &Option<Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn truthy(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn opt(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

/// `a - b` with Python's int/float result.
fn py_sub(a: &Value, b: &Value) -> Value {
    match (a.as_i64(), b.as_i64()) {
        (Some(x), Some(y)) if a.is_i64() && b.is_i64() => json!(x - y),
        _ => float(a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0)),
    }
}

/// The HUD factor the snapshot read, as given (`scale.get("scale")` of the field).
fn hud_scale(snapshot: Option<&Snapshot>) -> Option<f64> {
    match field(snapshot, "hud_scale") {
        Some(Value::Object(map)) => map.get("scale").and_then(Value::as_f64),
        _ => None,
    }
}

/// `scale or image.size[1] / 1665`.
fn scale_or(scale: Option<f64>, image: &RgbImage) -> f64 {
    scale.filter(|s| *s != 0.0).unwrap_or(image.height() as f64 / 1665.0)
}

fn hull_ok_now(snapshot: Option<&Snapshot>) -> bool {
    match (num(&field(snapshot, "hull_current")), num(&field(snapshot, "hull_max"))) {
        (Some(hull), Some(maximum)) => hull_ok(hull, maximum),
        _ => false,
    }
}

fn hull_full(snapshot: Option<&Snapshot>) -> bool {
    match (num(&field(snapshot, "hull_current")), num(&field(snapshot, "hull_max"))) {
        (Some(hull), Some(maximum)) => hull >= maximum,
        _ => false,
    }
}

fn hull_lost(snapshot: Option<&Snapshot>) -> bool {
    field(snapshot, "hull_current").is_some() && !hull_ok_now(snapshot)
}

fn latest_of(observe: &Observe) -> Option<Arc<Snapshot>> {
    match observe() {
        Ok(Some(snapshot)) if snapshot.healthy => Some(snapshot),
        _ => None,
    }
}

fn canceled_at(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

fn obj(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn point_of(value: &Value) -> Option<(i64, i64)> {
    let items = value.as_array()?;
    let coordinate = |v: &Value| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64));
    Some((coordinate(items.first()?)?, coordinate(items.get(1)?)?))
}

fn point_value(point: (i64, i64)) -> Value {
    json!([point.0, point.1])
}

fn marker_value(marker: &Marker) -> Value {
    marker.plain()
}

fn is_yellow(marker: &Marker) -> bool {
    marker.colour == Some(Colour::Yellow)
}

fn colour_name(marker: &Marker) -> &'static str {
    marker.colour.map_or("None", |c| c.name())
}

/// The selected rock as `selected()` reads it.
#[derive(Debug, Clone)]
struct Target {
    identity: String,
    distance: Value,
    hp: Value,
    resource: Value,
    scan_state: Value,
    point: Option<(i64, i64)>,
    box_: Value,
}

impl Target {
    fn distance(&self) -> f64 {
        self.distance.as_f64().unwrap_or(0.0)
    }
    fn resource_in(&self, resources: &[String]) -> bool {
        self.resource.as_str().is_some_and(|r| resources.iter().any(|name| name == r))
    }
}

fn selected(snapshot: Option<&Snapshot>) -> Option<Target> {
    if field(snapshot, "asteroid_selected") != Some(Value::Bool(true)) {
        return None;
    }
    let identity = field(snapshot, "target_identity");
    let distance = field(snapshot, "distance");
    let (Some(Value::String(identity)), Some(distance @ Value::Number(_))) = (identity, distance) else { return None };
    // "track" (selection_track_id) was read too; nothing used it.
    Some(Target { identity, distance, hp: opt(field(snapshot, "target_current_hp")),
                  resource: opt(field(snapshot, "selected_scan_resource")),
                  scan_state: opt(field(snapshot, "selected_marker_scan_state")), point: None, box_: Value::Null })
}

/// A rock under fire (volley).
#[derive(Debug, Clone)]
struct Rock {
    identity: String,
    resource: Value,
    slots: Vec<u8>,
    point: Option<(i64, i64)>,
    since: f64,
    off: i64,
    entry: usize,
}

/// A point this view's choosing clicked that gave no rock to mine.
#[derive(Debug, Clone)]
struct Passed {
    point: (i64, i64),
    distance: Option<Value>,
}

/// A wanted rock past the pick range (far_wanted), or a rock past the scanner (far).
#[derive(Debug, Clone)]
struct FarRow {
    point: (i64, i64),
    distance: Value,
    around: i64,
}

impl FarRow {
    fn distance(&self) -> f64 {
        self.distance.as_f64().unwrap_or(0.0)
    }
}

/// This spot: views turned to, scanned rocks seen, the first view (a full circle brings it back).
/// skip: points the passes from here learnt to leave (nothing there, not wanted, out of reach, empty).
#[derive(Debug, Clone, Default)]
struct Spot {
    turns: i64,
    scanned: i64,
    /// Rocks a scan was sent to here (verified or not): the survey's count.
    surveyed: i64,
    first: Option<Vec<u8>>,
    turning: bool,
    dark_turns: i64,
    pitches: i64,
    skip: Vec<Value>,
    far: Vec<FarRow>,
    far_wanted: Vec<FarRow>,
}

impl Spot {
    /// `spot.update(turns=0, scanned=0, first=None, turning=True, dark_turns=0, pitches=0, skip=[])`.
    fn reset(&mut self) {
        (self.turns, self.scanned, self.first, self.turning, self.dark_turns, self.pitches) = (0, 0, None, true, 0, 0);
        self.surveyed = 0;
        self.skip.clear();
    }
}

/// The threat watch (watch()); off for cleanup.
struct Guard {
    on: bool,
    hull: VecDeque<(f64, Value)>,
    drain: VecDeque<(f64, Value)>,
    looked: f64,
    enemies: Vec<Marker>,
    /// The newest image the threat look read, kept as the evidence of a stop it did not see.
    seen: Option<RgbImage>,
    /// The newest threat look read the sector's outpost as destroyed.
    outpost_destroyed: bool,
    /// The blue ships' names read in this run.
    ships: BTreeSet<String>,
}

/// What the delivery gate (`allowed`) reads, shared with the dispatcher's thread.
struct Gate {
    galaxy_open: AtomicBool,
    retreating: AtomicBool,
    g_on: AtomicBool,
    cleaning: AtomicBool,
    lit: Mutex<BTreeSet<u8>>,
    slot_keys: BTreeSet<String>,
    observe: Observe,
    cancel_path: PathBuf,
}

impl Gate {
    fn lit(&self) -> BTreeSet<u8> {
        self.lit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn is_lit(&self, slot: u8) -> bool {
        self.lit.lock().unwrap_or_else(|e| e.into_inner()).contains(&slot)
    }
    fn any_lit(&self) -> bool {
        !self.lit.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
    fn light(&self, slot: u8) {
        self.lit.lock().unwrap_or_else(|e| e.into_inner()).insert(slot);
    }
    fn unlight(&self, slot: u8) {
        self.lit.lock().unwrap_or_else(|e| e.into_inner()).remove(&slot);
    }
    fn lit_key(&self, key: &str) -> bool {
        key.parse::<u8>().is_ok_and(|slot| self.is_lit(slot))
    }

    /// Clicks, thrust and G on need a fresh image with at least half the hull; G off and PageDown always go.
    fn allowed(&self, record: &ActionRecord) -> bool {
        let key = record.key.as_deref().unwrap_or("");
        let click = record.kind == "mouse_click";
        let slot_key = record.key.is_some() && self.slot_keys.contains(key);
        if self.galaxy_open.load(Ordering::SeqCst) && (key == "N" || key == "Escape" || click) {
            return true; // the map hides the HUD: live, its closing N was refused and left it open
        }
        if self.retreating.load(Ordering::SeqCst) && (click || key == "PageUp") {
            return true; // a retreat goes whatever the hull reads
        }
        if key == "PageDown" || (key == "G" && self.g_on.load(Ordering::SeqCst))
            || (slot_key && (self.cleaning.load(Ordering::SeqCst) || self.lit_key(key))) {
            return true;
        }
        if slot_key {
            return !canceled_at(&self.cancel_path) && hull_ok_now(latest_of(&self.observe).as_deref());
        }
        (click || ["G", "PageUp", "C", "N", "Escape"].contains(&key)) && !canceled_at(&self.cancel_path)
            && hull_ok_now(latest_of(&self.observe).as_deref())
    }
}

/// `journal=diagnostic.journal`.
struct RunJournal(Arc<DiagnosticRun>);

impl crate::input::Journal for RunJournal {
    fn submit(&self, event: Value) -> Result<bool, String> {
        Ok(self.0.submit(&event))
    }
}

/// `diagnostic.attach(backend=backend)`.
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

/// `diagnostic.attach_dispatcher(dispatcher)`.
struct Delivered(Arc<dyn Dispatcher>);

impl Deliveries for Delivered {
    fn deliveries(&self) -> Result<Vec<Value>, String> {
        self.0.delivery_values()
    }
}

/// The reward log while it is out for its own call (switch): it takes no offers then.
/// Where a turn clicks (`toward`).
#[derive(Clone, Copy)]
enum Toward {
    Turn,
    Darkest,
    /// pitch_point, up on the first pitch.
    Pitch,
}

/// The ranges and limits a run keeps (MiningOptions without the callables).
struct Limits {
    frame_size: (u32, u32),
    targets: Option<usize>,
    fire_from: f64,
    fire_on: f64,
    stop_at: f64,
    max_target_distance: f64,
    stall_seconds: f64,
    approach_seconds: f64,
    stop_timeout: f64,
    turn_seconds: f64,
    deceleration: f64,
    roam_distance: f64,
    roam_moves: i64,
    turn_views: i64,
    turn_settle: f64,
    survey: i64,
    in_place: bool,
    lost_seconds: f64,
    yield_delay: f64,
    focus_wait: f64,
    delivery_timeout: f64,
    hull_drop: f64,
    hull_window: f64,
    hull_drain: f64,
    drain_window: f64,
    threat_every: f64,
    player_range: f64,
    retreat_seconds: f64,
    retreat_calm: f64,
    close_range: f64,
    platform_range: f64,
    turn_clicks: i64,
    rock_seconds: f64,
    brake_at: Option<f64>,
    scan_while_mining: bool,
    scan_every: f64,
    galaxy_look: bool,
    map_settle: f64,
    max_reaims: i64,
    dry_seconds: f64,
    mend_seconds: f64,
    move_on_distance: f64,
    move_ons: i64,
    yellow_resumes: i64,
    cruise_speed: Option<f64>,
    beacon_jumps: i64,
    jump_seconds: f64,
    dialog_seconds: f64,
    transit_range: f64,
    clear_wait: f64,
    scan_reach: f64,
}

/// One Auto-mine run: the state Python's closures shared.
struct Mining {
    l: Limits,
    world: Arc<dyn World>,
    observe: Observe,
    raw_frame: Option<FrameFn>,
    focused: Option<Check>,
    read_slots: SlotStatesFn,
    resources_now: Option<ResourcesNow>,
    on_decision: Option<OnDecision>,
    pass_runner: PassRunner,
    choose: Choose,
    output: PathBuf,
    cancel_path: PathBuf,
    diagnostic: Arc<DiagnosticRun>,
    backend: Arc<RecordingInputBackend>,
    dispatcher: Option<Arc<dyn Dispatcher>>,
    rewards: Arc<Mutex<Box<dyn Rewards>>>,
    gate: Arc<Gate>,
    weapons_state: Arc<AtomicBool>,
    moving_state: Arc<AtomicBool>,
    resources: Vec<String>,
    laser_slots: Vec<u8>,
    mined: IndexMap<String, i64>,
    skipped: IndexMap<String, i64>,
    yields: IndexMap<String, i64>,
    result: Map<String, Value>,
    /// result["targets"]: the entries, which later steps update.
    entries: Vec<Map<String, Value>>,
    tried: Vec<String>,
    guard: Guard,
    // For the threat record: the latest clicks and speed readings. Live in Hatir, hits of 2600-2900
    // came while scanning or choosing, the ship read as stopped: drifting from a click, or a turn?
    clicks: VecDeque<Value>,
    speeds: VecDeque<Value>,
    kept: HashMap<String, i64>,
    docked_looked: f64,
    /// The nearest wanted rock the last scan pass found: its row (point, resource, distance).
    prefer: Option<Value>,
    spot: Spot,
    // Points this view's choosing clicked that gave no rock to mine ({"point"}, with "distance" for
    // rocks past the pick range), not clicked again while the view holds: live 2026-12-04 to 12-08
    // each choosing clicked the same eight points once more (214 too_far clicks in a day; clicks
    // selecting nothing, a tried rock or another resource), a choice took 9-14 s against 1-5 s in
    // November and rocks per hour fell from 28-33 to 17-20.
    passed: Vec<Passed>,
    /// The panel's decision graph: the rock being worked on and the latest choices, newest last.
    decisions: VecDeque<Value>,
    current: Value,
    shown: Option<String>,
    rocks: Vec<Rock>,
    /// A ram (watch): the flight under way stops.
    bumped: bool,
    no_card: i64,
    jumps: i64,
    jumped_with: i64,
    transits: i64,
    transited_with: i64,
    next_scan: f64,
    resumed: i64,
    last_rock: f64,
    moved_on: (i64, i64),
    limits: Map<String, Value>,
}

const MAX_DECISIONS: usize = 12;

impl Mining {
    fn monotonic(&self) -> f64 {
        self.world.monotonic()
    }
    fn sleep(&self, seconds: f64) {
        self.world.sleep(seconds)
    }
    fn time_at(&self, digits: usize) -> Value {
        float(round_to(self.world.time(), digits))
    }
    fn total_mined(&self) -> i64 {
        self.mined.values().sum()
    }
    fn reason(&self) -> String {
        self.result.get("reason").and_then(Value::as_str).unwrap_or("").to_string()
    }
    fn set_result(&mut self, state: &str, reason: &str) {
        self.result.insert("state".into(), json!(state));
        self.result.insert("reason".into(), json!(reason));
    }
    fn g_on(&self) -> bool {
        self.gate.g_on.load(Ordering::SeqCst)
    }
    fn galaxy_open(&self) -> bool {
        self.gate.galaxy_open.load(Ordering::SeqCst)
    }
    fn set_galaxy_open(&self, open: bool) {
        self.gate.galaxy_open.store(open, Ordering::SeqCst)
    }
    fn set_moving(&self, on: bool) {
        self.moving_state.store(on, Ordering::SeqCst)
    }
    /// `weapons_state["on"] = g_on["on"] or bool(lit)`.
    fn weapons_state_now(&self) {
        self.weapons_state.store(self.g_on() || self.gate.any_lit(), Ordering::SeqCst)
    }

    fn canceled(&self) -> bool {
        canceled_at(&self.cancel_path)
    }

    fn latest(&self) -> Option<Arc<Snapshot>> {
        latest_of(&self.observe)
    }

    /// The run's frame source, each image offered to the reward log first (`rewards.tapped(frame)`).
    fn frame(&mut self) -> Result<Option<RgbImage>, Exception> {
        let Some(frame) = self.raw_frame.clone() else {
            return Err(Exception::new("TypeError", "'NoneType' object is not callable"));
        };
        let taken = self.monotonic();
        let image = frame()?;
        self.rewards().offer(image.as_ref(), taken);
        Ok(image)
    }

    fn fresh(&mut self, after: f64, timeout: f64) -> R<Option<Arc<Snapshot>>> {
        let deadline = self.monotonic() + timeout;
        while self.monotonic() < deadline {
            let snapshot = self.latest();
            if let Some(snapshot) = snapshot.filter(|s| s.acquired_at > after) {
                self.watch(&snapshot)?;
                return Ok(Some(snapshot));
            }
            self.sleep(0.05);
        }
        Ok(None)
    }

    /// Before thrust and at each step: the watch, with the image search not waiting its turn.
    fn check_threats(&mut self) -> R<()> {
        if let Some(snapshot) = self.latest() {
            self.guard.looked = 0.;
            self.watch(&snapshot)?;
        }
        Ok(())
    }

    /// The speeds read in the last 3 s fall: the ship is slowing.
    fn slowing(&self) -> bool {
        let now = self.world.time();
        let recent: Vec<f64> = self.speeds.iter()
            .filter(|row| row["at"].as_f64().is_some_and(|at| now - at <= 3.0))
            .filter_map(|row| row["speed"].as_f64()).collect();
        recent.len() >= 2 && recent.windows(2).all(|pair| pair[1] < pair[0])
    }

    fn note_speed(&mut self, speed: &Option<Value>) {
        if let Some(value) = num(speed) {
            let last = self.speeds.back().and_then(|row| row["speed"].as_f64());
            if last != Some(value) {
                if self.speeds.len() == 6 {
                    self.speeds.pop_front();
                }
                let at = self.time_at(1);
                self.speeds.push_back(json!({"at": at, "speed": speed.clone().unwrap()}));
            }
        }
    }

    /// Live, a Colonial player closed to 449 m and took the hull from 5005 to 0 in 40 s
    /// while the run flew on. Every reading checks the hull's fall; every couple of seconds
    /// an image is searched for blue (player) labels.
    fn watch(&mut self, snapshot: &Snapshot) -> R<()> {
        if !self.guard.on {
            return Ok(());
        }
        let (hull, now) = (field(Some(snapshot), "hull_current"), self.monotonic());
        let speed = field(Some(snapshot), "speed");
        self.note_speed(&speed);
        if let (Some(hull_value), Some(hull)) = (hull.clone(), num(&hull)) {
            self.guard.hull.push_back((now, hull_value.clone()));
            // The reading before this one stays however old: live, a collision during a 4 s
            // turn wait fell between two readings 5 s apart and went unseen.
            while self.guard.hull.len() > 2 && now - self.guard.hull[0].0 > self.l.hull_window {
                self.guard.hull.pop_front();
            }
            let top = max_value(&self.guard.hull);
            if !self.guard.hull.is_empty() && top.as_f64().unwrap_or(0.0) - hull > self.l.hull_drop {
                if self.ram_seen(snapshot) {
                    // A collision: the flight stops (approach, roam) and mining goes on. Live, the
                    // retreat from a ram flew on at full throttle through the field.
                    let lost = py_sub(&max_value(&self.guard.hull), &hull_value);
                    let speeds = Value::Array(self.speeds.iter().cloned().collect());
                    self.decide("rammed", vec![("hull", hull_value.clone()), ("lost", lost), ("speeds", speeds)]);
                    self.keep_frame("ram");
                    self.guard.hull.clear();
                    self.guard.drain.clear();
                    self.bumped = true;
                    return Ok(());
                }
                return Err(Fault::Threat(Threat { reason: "under_attack".into(), marker: None }));
            }
            // A slow fall too: live in Hatir, a Phantom Maul's 12-40 per hit (about 30/s) never
            // made 200 in 4 s; the run mined on to half the hull, and the retreat came too late.
            self.guard.drain.push_back((now, hull_value));
            while now - self.guard.drain[0].0 > self.l.drain_window {
                self.guard.drain.pop_front();
            }
            if max_value(&self.guard.drain).as_f64().unwrap_or(0.0) - hull > self.l.hull_drain {
                self.keep_seen("attack-drain");
                return Err(Fault::Threat(Threat { reason: "under_attack".into(), marker: None }));
            }
        }
        if self.raw_frame.is_some() && now - self.guard.looked >= self.l.threat_every {
            self.guard.looked = now;
            let scale = hud_scale(Some(snapshot));
            let image = self.frame().ok().flatten();
            if let Some(image) = image {
                // The user, 2026-12-28: the outpost destroyed, jump away quickly. On two looks in a
                // row; the controller starts the jump once this run has let go of the input.
                let destroyed = self.world.outpost_destroyed(&image);
                if destroyed && self.guard.outpost_destroyed {
                    self.guard.seen = Some(image);
                    self.keep_seen("outpost-destroyed");
                    return Err(Fault::Threat(Threat { reason: OUTPOST_DESTROYED.into(), marker: None }));
                }
                self.guard.outpost_destroyed = destroyed;
                // Enemies by colour (factions.py): blue players and yellow NPCs; red are allies.
                let found = self.world.enemy_markers(&image, scale_or(scale, &image));
                let in_range = self.in_range(self.not_selected(found, Some(snapshot)));
                // The user, 2026-12-28: "you keep running from NPCs"; bots attack only from near
                // (colonial_ships.rs). A blue ship counts once its name can be read, and a bot only
                // within its attack distance.
                let mut markers = Vec::new();
                let mut bots = Vec::new();
                let mut names: Vec<(Marker, String)> = Vec::new();
                for marker in in_range {
                    if is_yellow(&marker) {
                        markers.push(marker);
                        continue;
                    }
                    if marker.distance > NAME_RANGE {
                        continue;
                    }
                    let ship = self.world.ship_name(&image, scale_or(scale, &image), &marker);
                    if let Some(ship) = &ship {
                        self.note_ship(ship, &marker, &image);
                        names.push((marker.clone(), ship.label.clone()));
                    }
                    match ship.and_then(|ship| ship.attacks_within) {
                        Some(near) if marker.distance > near => {}
                        Some(_) => {
                            bots.push(marker.clone());
                            markers.push(marker);
                        }
                        None => markers.push(marker),
                    }
                }
                // The same enemy (its colour, within 500 m of where it was) on two looks in a row:
                // one misread label stopped a run (a yellow "3915" read as 391 m).
                // A yellow one within `platform_range` counts as it is: platforms sit still and
                // attack nearer than 2 km. A blue one only near (`close_range`) or closing in (50 m nearer than
                // the look before) while this ship is stopped, so its own flight does not count; a
                // bot's attack distance is all it needs.
                // Damage (the hull's fall) ends a run anyway.
                let stopped = num(&field(Some(snapshot), "speed")) == Some(0.0);
                let again: Vec<Marker> = markers.iter().filter(|m| self.guard.enemies.iter().any(|seen| {
                    m.colour == seen.colour && (m.distance - seen.distance).abs() <= 500
                        && (is_yellow(m) || bots.contains(m) || m.distance as f64 <= self.l.close_range
                            || stopped && m.distance <= seen.distance - 50)
                })).cloned().collect();
                self.guard.enemies = markers.clone();
                self.guard.seen = Some(image.clone());
                if !again.is_empty() {
                    markers = again;
                    self.keep_threat_frame(&image, &markers);
                    let nearest = nearest(&markers).clone();
                    let name = names.iter().find(|(m, _)| *m == nearest).map_or(String::new(), |(_, name)| format!(" ({name})"));
                    return Err(Fault::Threat(Threat {
                        reason: format!("hostile_near: {} enemy at {} m{name}", colour_name(&nearest), nearest.distance),
                        marker: Some(nearest),
                    }));
                }
            }
        }
        Ok(())
    }

    /// A blue ship's name, once a run, with the picture it was read on: the user says of each new
    /// one whether it is a bot.
    fn note_ship(&mut self, ship: &ShipName, marker: &Marker, image: &RgbImage) {
        if !self.guard.ships.insert(ship.label.clone()) {
            return;
        }
        let picture = format!("blue-ship-{:02}.png", self.guard.ships.len());
        let _ = image.save(self.diagnostic.directory.join(&picture)); // evidence only
        self.decide("blue_ship", vec![("name", json!(ship.label)), ("distance", json!(marker.distance)),
                                      ("bot", json!(ship.attacks_within.is_some())), ("picture", json!(picture))]);
    }

    /// The combat log's newest line names an asteroid as the damage's source (rammed), on
    /// one of a few frames: the line can come a moment after the hull reading.
    fn ram_seen(&mut self, snapshot: &Snapshot) -> bool {
        if self.raw_frame.is_none() {
            return false;
        }
        let scale = hud_scale(Some(snapshot));
        let mut last = None;
        for _ in 0..3 {
            let image = self.frame().ok().flatten();
            if let Some(image) = image {
                if self.world.rammed(&image, scale_or(scale, &image)) {
                    return true;
                }
                last = Some(image);
            }
            self.sleep(0.3);
        }
        // The frame the hull drop was judged an attack on: live 2026-12-15, two such stops (one a
        // rock hit the log reader missed) left nothing to tell which it was. Evidence only.
        if let Some(image) = last {
            let _ = image.save(self.diagnostic.directory.join("attack.png"));
        }
        false
    }

    /// Without the selected rock's own label: the game draws a selected object's bracket and
    /// distance in gold, which reads as a yellow enemy. Live in Hatir, the rock being mined
    /// ("ASTEROID 3065") ended a run as "yellow enemy at 3066 m".
    fn not_selected(&self, markers: Vec<Marker>, snapshot: Option<&Snapshot>) -> Vec<Marker> {
        let distance = num(&field(snapshot, "distance"));
        let (Some(true), Some(distance)) = (field(snapshot, "asteroid_selected").map(|v| v == Value::Bool(true)), distance) else {
            return markers;
        };
        markers.into_iter().filter(|m| (m.distance as f64 - distance).abs() > 50f64.max(0.03 * distance)).collect()
    }

    /// The enemy labels the watch acts on: blue ones within `player_range`, yellow ones
    /// within `platform_range`.
    fn in_range(&self, markers: Vec<Marker>) -> Vec<Marker> {
        markers.into_iter()
            .filter(|m| m.distance as f64 <= if is_yellow(m) { self.l.platform_range } else { self.l.player_range })
            .collect()
    }

    /// Whether flying `distance` m toward `point` in `image` ends within `platform_range`
    /// of a yellow label there (gap).
    fn toward_platform(&mut self, image: Option<&RgbImage>, point: (f64, f64), distance: f64) -> bool {
        let Some(image) = image else { return false };
        let scale = hud_scale(self.latest().as_deref());
        let found = self.world.enemy_markers(image, scale_or(scale, image));
        let markers = self.not_selected(found, self.latest().as_deref());
        markers.iter().filter(|m| is_yellow(m)).any(|m| {
            gap((image.width(), image.height()), point, distance, (m.x as f64, m.y as f64, m.distance as f64), 60.0)
                < self.l.platform_range
        })
    }

    /// Right-clicks near the edge away from the enemy (turn_edge), `turn_seconds` apart,
    /// until no enemy label in range is in view; then as many again, so it ends up behind
    /// rather than just out of view; at most `turn_clicks`. The selection is dropped first:
    /// the game's Target camera holds on it, and the view would not follow the ship.
    fn turn_away(&mut self, mut marker: Option<Marker>) -> R<()> {
        if field(self.latest().as_deref(), "distance").is_some() {
            self.press("C")?;
        }
        let (mut clicks, mut out): (i64, Option<i64>) = (0, None);
        while clicks < self.l.turn_clicks && out.is_none_or(|out| clicks < 2 * out) && !self.canceled() {
            if self.docked_now()? {
                return Ok(());
            }
            let Some(image) = self.capture()? else { break };
            if out.is_none() {
                let scale = hud_scale(self.latest().as_deref());
                let seen = self.in_range(self.world.enemy_markers(&image, scale_or(scale, &image)));
                if !seen.is_empty() {
                    marker = Some(nearest(&seen).clone());
                } else if clicks != 0 {
                    out = Some(clicks);
                    continue;
                }
            }
            let (x, y) = turn_edge((image.width(), image.height()), marker.as_ref().map(|m| m.x as f64));
            self.click(x, y, "mining_retreat_turn", "right")?;
            clicks += 1;
            self.sleep(self.l.turn_seconds);
        }
        self.decide("turned_away", vec![("clicks", json!(clicks))]);
        Ok(())
    }

    /// The user: on a confirmed threat retreat, not fight and not sit still. Lasers off, the
    /// ship turned away (turn_away), full throttle; on until no enemy is in range and the hull
    /// has not fallen for `retreat_calm` s, and from a yellow enemy until the flight has put
    /// `platform_range` (plus 500 m) between them: behind the ship its label is out of view.
    /// At most `retreat_seconds`; the cleanup then brakes. Live, a stopped ship was destroyed
    /// by an NPC in 2 minutes.
    fn retreat(&mut self, marker: Option<Marker>) -> R<()> {
        self.guard.on = false; // the retreat watches for itself
        self.weapons(false)?;
        self.lights_out()?;
        self.gate.retreating.store(true, Ordering::SeqCst);
        let outcome = self.retreat_flight(marker);
        self.gate.retreating.store(false, Ordering::SeqCst);
        outcome
    }

    fn retreat_flight(&mut self, marker: Option<Marker>) -> R<()> {
        self.turn_away(marker.clone())?;
        if self.reason() == "destroyed" {
            return Ok(());
        }
        let need = match &marker {
            Some(m) if is_yellow(m) => self.l.platform_range + 500.0 - m.distance as f64,
            _ => 0.0,
        };
        self.set_moving(true);
        self.result.insert("final_stop_observed".into(), json!(false));
        let mut last = self.press("PageUp")?;
        let started = self.monotonic();
        let mut calm = started;
        let (mut hull, mut looked, mut travelled, mut speed): (Option<Value>, f64, f64, f64) = (None, 0., 0., 0.);
        while self.monotonic() - started < self.l.retreat_seconds && !self.canceled() {
            if self.docked_now()? {
                break;
            }
            let snapshot = self.fresh(last, 2.0)?;
            if let Some(snapshot) = snapshot {
                let reading = num(&field(Some(&snapshot), "speed"));
                speed = reading.filter(|r| *r >= 0.0).unwrap_or(speed);
                travelled += speed * (snapshot.acquired_at - last);
                last = snapshot.acquired_at;
                let now_hull = field(Some(&snapshot), "hull_current");
                if let Some(now) = num(&now_hull) {
                    if hull.as_ref().is_some_and(|h| now < h.as_f64().unwrap_or(0.0) - 5.0) {
                        calm = self.monotonic();
                    }
                    hull = now_hull;
                }
            }
            if self.monotonic() - looked >= self.l.threat_every {
                looked = self.monotonic();
                if let Some(image) = self.capture()? {
                    let scale = hud_scale(self.latest().as_deref());
                    if !self.in_range(self.world.enemy_markers(&image, scale_or(scale, &image))).is_empty() {
                        calm = self.monotonic();
                    }
                    self.guard.seen = Some(image);
                }
            }
            if self.monotonic() - calm >= self.l.retreat_calm && travelled >= need {
                break;
            }
            self.publish("retreating", vec![("hull", opt(hull.clone())), ("travelled_m", json!(round_int(travelled)))]);
        }
        let seconds = round_int(self.monotonic() - started);
        if travelled < 100.0 {
            // Live 2026-12-15 a retreat from a Revenant recorded 0 m in 61 s and left no frame
            // to tell an unread speed from a ship that never flew.
            self.keep_seen("retreat-still");
        }
        self.decide("retreated", vec![("seconds", json!(seconds)), ("hull", opt(hull)), ("travelled_m", json!(round_int(travelled)))]);
        Ok(())
    }

    /// A numbered image beside the run's report at a ram or an unseen stop. Live 2026-12-10 a
    /// ram mid-transit was followed by 30 s without a stop and a second, fatal hit, and nothing
    /// showed what the ship did in between.
    fn keep_frame(&mut self, name: &str) {
        let count = {
            let count = self.kept.entry(name.to_string()).or_insert(0);
            *count += 1;
            *count
        };
        if let Ok(Some(image)) = self.capture() {
            let _ = image.save(self.diagnostic.directory.join(format!("{name}-{count:02}.png"))); // evidence only
        }
    }

    /// The threat look's newest image, saved as `name`.png: evidence only, no capture of its own.
    fn keep_seen(&self, name: &str) {
        if let Some(image) = &self.guard.seen {
            let _ = image.save(self.diagnostic.directory.join(format!("{name}.png")));
        }
    }

    /// The one image a threat stop was judged on, with the labels found, beside the run's
    /// report: the only frame a run keeps. Live, a stop on a player at 673 m left nothing
    /// to tell a hostile from a friendly ship passing.
    fn keep_threat_frame(&self, image: &RgbImage, markers: &[Marker]) {
        // evidence only: the stop goes ahead
        if image.save(self.diagnostic.directory.join("threat.png")).is_ok() {
            let markers: Vec<Value> = markers.iter().map(marker_value).collect();
            let _ = diagnostics::write_json(&self.diagnostic.directory.join("threat.json"), &json!({"markers": markers}));
        }
    }

    /// Sit still until the hull is full (threats still watched); False on a stop.
    fn regenerate(&mut self) -> R<bool> {
        if hull_full(self.latest().as_deref()) {
            return Ok(true);
        }
        let hull = field(self.latest().as_deref(), "hull_current");
        self.decide("regenerating", vec![("hull", opt(hull))]);
        while !self.canceled() {
            self.check_threats()?;
            let snapshot = self.latest();
            if hull_full(snapshot.as_deref()) {
                return Ok(true);
            }
            self.publish("regenerating", vec![("hull", opt(field(snapshot.as_deref(), "hull_current")))]);
            self.sleep(1.);
        }
        Ok(false)
    }

    /// Below half the hull no click goes through (the gate in `allowed`): sit still until it is
    /// back over half, threats still watched. Live in Hatir, a ram left 2411 of 5005 and the next
    /// click ended the run. False on a stop, or when the hull does not come back in `mend_seconds`.
    fn mend(&mut self) -> R<bool> {
        let hull = field(self.latest().as_deref(), "hull_current");
        if hull.is_none() {
            // Live 2026-12-14 and -15: both ships lost mended with no hull read, and nothing said why.
            self.keep_seen("hull-unread");
        }
        self.decide("mending", vec![("hull", opt(hull))]);
        let until = self.monotonic() + self.l.mend_seconds;
        while !self.canceled() && self.monotonic() < until {
            let snapshot = self.latest();
            if hull_ok_now(snapshot.as_deref()) {
                return Ok(true);
            }
            if field(snapshot.as_deref(), "hull_current").is_none() && self.lost()? {
                // Live 2026-11-30: lost to a yellow NPC mid-retreat, the ship came back docked at the
                // outpost and the run sat here 10 minutes with no hull to read, then ended hull_below_half.
                return Ok(false);
            }
            self.check_threats()?;
            self.publish("mending", vec![("hull", opt(field(snapshot.as_deref(), "hull_current")))]);
            self.sleep(1.);
        }
        if !self.canceled() {
            self.set_result("recorded", "hull_below_half");
        }
        Ok(false)
    }

    /// The whole run's steps and decisions, one JSON line each (run_timing sums them):
    /// the panel keeps only the last 12 decisions.
    fn record(&self, row: Map<String, Value>) {
        // timing is a reading only
        let Ok(text) = crate::pyjson::dumps(&Value::Object(row), crate::pyjson::DEFAULT) else { return };
        use std::io::Write;
        if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true)
            .open(self.diagnostic.directory.join("timeline.jsonl")) {
            let _ = out.write_all((text + "\n").as_bytes());
        }
    }

    fn decide(&mut self, kind: &str, detail: Vec<(&str, Value)>) {
        let mut decision = obj(vec![("at", self.time_at(1)), ("kind", json!(kind))]);
        let mut row = obj(vec![("at", self.time_at(2)), ("decision", json!(kind))]);
        let mut event = obj(vec![("decision", json!(kind))]);
        for (k, v) in detail {
            decision.insert(k.into(), v.clone());
            row.insert(k.into(), v.clone());
            event.insert(k.into(), v);
        }
        if self.decisions.len() == MAX_DECISIONS {
            self.decisions.pop_front();
        }
        self.decisions.push_back(Value::Object(decision));
        self.record(row);
        event_log::emit("auto_mine", "decision", None, Value::Object(event));
        if let Some(on_decision) = &self.on_decision {
            on_decision(kind);
        }
    }

    fn publish(&mut self, step: &str, extra: Vec<(&str, Value)>) {
        if VIEW_MOVES.contains(&step) {
            self.passed.clear();
        }
        if self.shown.as_deref() != Some(step) {
            let mut event = obj(vec![("state", json!(step)), ("previous", json!(self.shown))]);
            for (k, v) in &extra {
                event.insert(k.to_string(), v.clone());
            }
            event_log::emit("auto_mine", "state", None, Value::Object(event));
            self.shown = Some(step.to_string());
            self.record(obj(vec![("at", self.time_at(2)), ("step", json!(step))]));
        }
        let mut state = obj(vec![
            ("step", json!(step)), ("mined", counter(&self.mined)), ("yield", counter(&self.yields)),
            ("targets", json!(self.entries.len())), ("scans", self.result["scans"].clone()), ("moves", self.result["moves"].clone()),
            ("target", self.current.clone()), ("decisions", Value::Array(self.decisions.iter().cloned().collect())),
            ("limits", Value::Object(self.limits.clone())),
            ("spot", json!({"turns": self.spot.turns, "scanned": self.spot.scanned})),
        ]);
        for (k, v) in extra {
            state.insert(k.into(), v);
        }
        let state = Value::Object(state);
        self.result.insert("loop".into(), state.clone());
        self.diagnostic.update_execution(Update {
            phase: Some(step.into()), loop_step: Some(state), progress: Some(format!("{} asteroids mined", self.total_mined())),
            processing: Some("mining scanned asteroids".into()), waiting_for: Some(step.into()),
            expected_next_step: Some("stop with F8 or the panel".into()), ..Update::default()
        });
    }

    fn delivered(&mut self, first: &ActionRecord, last: &ActionRecord, label: &str) -> R<f64> {
        let deadline = self.monotonic() + self.l.delivery_timeout;
        let dispatcher = self.dispatcher.clone().ok_or_else(|| runtime("dispatcher_not_started"))?;
        while self.monotonic() < deadline {
            let done: HashMap<u64, crate::native_input::DeliveryRecord> = dispatcher.deliveries().into_iter()
                .filter_map(|row| row.request_sequence.map(|sequence| (sequence, row))).collect();
            if let Some(error) = dispatcher.error() {
                return Err(runtime(error));
            }
            if let (Some(head), Some(tail)) = (done.get(&first.sequence), done.get(&last.sequence)) {
                if head.outcome != "injected" {
                    return Err(runtime(format!("{label}_not_delivered: {}", head.outcome)));
                }
                return Ok(tail.at);
            }
            self.sleep(0.01);
        }
        Err(runtime(format!("{label}_delivery_timeout")))
    }

    /// Captures and inputs need the game in front: wait for it rather than fail
    /// (clicking into another window, such as a chat, takes the focus away).
    ///
    /// Cleanup keys wait through a stop too and never raise: the dispatcher
    /// refuses, fatally, any key while another window is in front.
    fn wait_focus(&mut self, cleanup: bool) -> R<()> {
        let Some(focused) = self.focused.clone() else { return Ok(()) };
        if focused() {
            return Ok(());
        }
        let lost = self.monotonic();
        event_log::emit("auto_mine", "focus_lost", None, json!({"cleanup": cleanup}));
        let until = lost + self.l.focus_wait;
        while self.monotonic() < until && (cleanup || !self.canceled()) {
            self.publish("waiting_for_game_focus", Vec::new());
            self.sleep(0.5);
            if focused() {
                let seconds = round_to(self.monotonic() - lost, 1);
                event_log::emit("auto_mine", "focus_regained", None, json!({"seconds": float(seconds)}));
                self.sleep(0.5); // let the window settle in front before capturing
                return Ok(());
            }
        }
        let seconds = round_to(self.monotonic() - lost, 1);
        event_log::emit("auto_mine", "focus_wait_ended", None,
                        json!({"seconds": float(seconds), "canceled": self.canceled(), "cleanup": cleanup}));
        if !self.canceled() && !cleanup {
            return Err(runtime("game_window_not_in_front"));
        }
        Ok(())
    }

    /// Live: one click was refused by the gate above (no fresh half-hull image
    /// at that instant) and ended a run that had mined five rocks. Try again on a
    /// fresh image, twice; a stop or a real hull loss still ends it.
    ///
    /// Live 2026-11-26 in Hatir: a Colonial player wore the hull down to half while the lasers
    /// worked; all three tries were refused and the run ended 'mining_select_not_delivered'
    /// and was handed over as a code fault.
    ///
    /// Live 2026-11-29 in Hatir: a ram left 2239 of 5005, the mend ended just over half, and a
    /// minute later the hull read under half or unread and all three tries were refused at once.
    /// So each refusal mends first (sits still until a fresh read shows half the hull, up to
    /// `mend_seconds`); a hull that does not come back ends the run naming it.
    fn retried(&mut self, send: &dyn Fn(&mut Mining) -> R<f64>) -> R<f64> {
        let mut attempt = 0;
        loop {
            match send(self) {
                Ok(at) => return Ok(at),
                Err(exc) => {
                    if !exc.is_runtime() || !exc.message().contains("skipped_dependency") || self.canceled() {
                        return Err(exc);
                    }
                    if !self.mend()? {
                        if self.canceled() {
                            return Err(exc);
                        }
                        return Err(runtime(format!("hull_below_half: {}", exc.message())));
                    }
                    if attempt == 2 {
                        return Err(exc);
                    }
                }
            }
            attempt += 1;
        }
    }

    fn is_cleanup(&self, key: &str) -> bool {
        key == "PageDown" || key == "G" && self.g_on()
            || self.gate.slot_keys.contains(key) && (self.gate.cleaning.load(Ordering::SeqCst) || self.gate.lit_key(key))
    }

    fn press(&mut self, key: &str) -> R<f64> {
        let cleanup = self.is_cleanup(key);
        let key = key.to_string();
        let send = move |run: &mut Mining| -> R<f64> {
            run.wait_focus(cleanup)?;
            let context = Context { reason: format!("mining_{}", key.to_lowercase()), ..Context::default() };
            let (down, up) = run.backend.press_key(&key, &context).map_err(|e| Fault::Error(input_error(e)))?;
            run.delivered(&down, &up, &key)
        };
        if cleanup { send(self) } else { self.retried(&send) }
    }

    /// A game dialog that answers to clicks (live: a squadron invitation by another player at
    /// the Hatir beacon, No / Yes under the scan pass's clicks) is never clicked: the run waits
    /// for it to go, up to `dialog_seconds`, its picture kept as dialog.png.
    fn dialog_wait(&mut self) -> R<()> {
        let Some(image) = self.capture()? else { return Ok(()) };
        let scale = self.map_scale(&image);
        if !self.world.dialog_shown(&image, scale) {
            return Ok(());
        }
        self.decide("dialog_open", Vec::new());
        let _ = image.save(self.diagnostic.directory.join("dialog.png"));
        let until = self.monotonic() + self.l.dialog_seconds;
        while self.monotonic() < until && !self.canceled() {
            self.publish("dialog_open", Vec::new());
            self.sleep(2.);
            if let Some(image) = self.capture()? {
                let scale = self.map_scale(&image);
                if !self.world.dialog_shown(&image, scale) {
                    self.decide("dialog_gone", Vec::new());
                    return Ok(());
                }
            }
        }
        if !self.canceled() {
            return Err(runtime("dialog_left_open"));
        }
        Ok(())
    }

    fn click(&mut self, x: i64, y: i64, reason: &str, button: &str) -> R<f64> {
        if !self.galaxy_open() {
            self.dialog_wait()?;
        }
        if self.clicks.len() == 4 {
            self.clicks.pop_front();
        }
        let at = self.time_at(1);
        self.clicks.push_back(json!({"at": at, "reason": reason, "button": button, "x": x, "y": y}));
        if button != "left" {
            self.passed.clear(); // a right click steers: the view moves
        }
        let (reason, button) = (reason.to_string(), button.to_string());
        let send = move |run: &mut Mining| -> R<f64> {
            run.wait_focus(false)?;
            let context = Context { reason: reason.clone(), ..Context::default() };
            let record = run.backend.click_mouse(x, y, &button, &context).map_err(|e| Fault::Error(input_error(e)))?;
            run.delivered(&record, &record, &reason)
        };
        self.retried(&send)
    }

    fn weapons(&mut self, on: bool) -> R<()> {
        if self.g_on() != on {
            // The flag changes only once G is delivered: while it is still on, the
            // gates let the off press through even after a stop or a hull below half.
            self.press("G")?;
            self.gate.g_on.store(on, Ordering::SeqCst);
            self.weapons_state.store(on || self.gate.any_lit(), Ordering::SeqCst);
        }
        Ok(())
    }

    fn stop_ship(&mut self) -> R<()> {
        if !self.moving_state.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut pressed = self.press("PageDown")?;
        let mut at = pressed;
        let (mut deadline, mut zero) = (self.monotonic() + self.l.stop_timeout, 0);
        let last_chance = deadline + self.l.stop_timeout;
        // (distance, since): live 2026-12-08 in Hatir the speed sat over a bright planetoid and
        // did not read for a minute after braking; the run ended stop_not_observed. With the
        // speed unread, a distance to the selected rock that holds for 3 s is a stop.
        let mut held: Option<(f64, f64)> = None;
        loop {
            if self.monotonic() >= deadline {
                // A stop still under way is waited out (live 2026-12-16 in Hatir: after a turn's
                // right-click the speed fell 17.2 to 10.8 m/s in the last 3 s of the 30 and was 0
                // 13 s later; the run ended stop_not_observed).
                if self.monotonic() < last_chance && self.slowing() {
                    deadline = self.monotonic() + 3.0;
                } else {
                    break;
                }
            }
            let snapshot = self.fresh(at, 2.0)?;
            if self.monotonic() - pressed >= 4.0 {
                // PageDown again while no stop shows (nothing when the throttle is already at idle):
                // live 2026-12-10 one PageDown after a ram showed no stop for 30 s, and the ship hit
                // a second rock.
                pressed = self.press("PageDown")?;
            }
            if let Some(snapshot) = snapshot {
                at = snapshot.acquired_at;
                let (speed, distance) = (field(Some(&snapshot), "speed"), field(Some(&snapshot), "distance"));
                self.note_speed(&speed);
                zero = if num(&speed) == Some(0.0) { zero + 1 } else { 0 };
                if zero >= 2 {
                    self.set_moving(false);
                    self.result.insert("final_stop_observed".into(), json!(true));
                    return Ok(());
                }
                match (&speed, distance.as_ref().and_then(Value::as_f64)) {
                    (Some(_), _) | (_, None) => held = None,
                    (None, Some(d)) => match held {
                        Some((h, since)) if (d - h).abs() <= 2.0 => {
                            if at - since >= 3.0 {
                                self.set_moving(false);
                                self.result.insert("final_stop_observed".into(), json!("distance_held"));
                                self.decide("stopped_by_distance", vec![("distance", distance.clone().unwrap())]);
                                return Ok(());
                            }
                        }
                        _ => held = Some((d, at)),
                    },
                }
            }
        }
        if self.lost()? {
            // Live 2026-12-03 in Hatir: a Revenant destroyed the ship mid-retreat; docked, there is
            // no speed to read and the run ended navigation_stop_not_observed.
            return Ok(());
        }
        let speeds = Value::Array(self.speeds.iter().cloned().collect());
        self.decide("stop_unseen", vec![("speeds", speeds)]);
        self.keep_frame("stop-unseen");
        Err(runtime("stop_not_observed"))
    }

    /// No hull to read and the hangar in view: destroyed. Checked at most every 2 s. Live
    /// 2026-12-10 a Revenant destroyed the ship as a retreat began, and the run clicked ten turns
    /// and 'retreated' two minutes in the outpost's hangar.
    fn docked_now(&mut self) -> R<bool> {
        if self.reason() == "destroyed" {
            return Ok(true);
        }
        if field(self.latest().as_deref(), "hull_current").is_some() || self.monotonic() - self.docked_looked < 2.0 {
            return Ok(false);
        }
        self.docked_looked = self.monotonic();
        self.lost()
    }

    /// The ship shows docked at the outpost where it should be flying: it was destroyed.
    fn lost(&mut self) -> R<bool> {
        let image = self.capture()?;
        if !self.world.docked(image.as_ref()) {
            return Ok(false);
        }
        self.set_moving(false);
        self.decide("destroyed", Vec::new());
        self.set_result("recorded", "destroyed");
        Ok(true)
    }

    /// `target` with its marker's resource when the marker reads within `wait` s. The marker
    /// flickers: live 2026-12-10 a rock's read alternated between "empty" and nothing about once a
    /// second, a pick on a blank read took its colour for Tylium, and the run flew 500 m to an
    /// empty rock.
    fn marker_read(&mut self, target: Target, mut after: f64) -> R<Target> {
        let until = self.monotonic() + 1.5;
        while target.resource.is_null() && self.monotonic() < until && !self.canceled() {
            let Some(snapshot) = self.fresh(after, 0.5)? else { continue };
            after = snapshot.acquired_at;
            if let Some(now) = selected(Some(&snapshot))
                && now.identity == target.identity && !now.resource.is_null() {
                return Ok(Target { resource: now.resource, scan_state: now.scan_state, ..target });
            }
        }
        Ok(target)
    }

    /// A fresh image, tried again every 0.5 s for `clear_wait` s when it fails: focus may have
    /// left, or another window covers part of the game (live: RustDesk's window over the corner
    /// ended a run; Ship.capture does the same for the farms).
    fn capture(&mut self) -> R<Option<RgbImage>> {
        let until = self.monotonic() + self.l.clear_wait;
        loop {
            self.wait_focus(false)?;
            match self.frame() {
                Ok(image) => return Ok(image),
                Err(exc) => {
                    if self.monotonic() >= until || self.canceled() {
                        return Err(Fault::Error(exc));
                    }
                    self.publish("waiting_for_clear_game_window", Vec::new());
                    self.sleep(0.5);
                }
            }
        }
    }

    /// Click scanned rocks of enabled resources until one verifies; None when none does.
    /// The nearest wanted rock the last scan pass found is tried first (live: a Water rock
    /// at 477 m ended the pass and the run flew to one at 947 m).
    fn pick_target(&mut self) -> R<Option<Target>> {
        // The rock selected now, when it is a scanned one of a wanted resource: the pass that just
        // scanned it leaves it selected. Live, a Water rock scanned in range was dropped for a turn
        // because its tint went unseen; the marker of the selected rock reads the resource.
        let now = selected(self.latest().as_deref());
        if let Some(now) = now
            && !self.tried.contains(&now.identity) && now.resource_in(&self.resources)
            && now.distance() <= self.l.max_target_distance {
            let mut point = self.on_screen()?;
            if point.is_some() && now.distance() > self.l.fire_from && !hull_full(self.latest().as_deref()) {
                point = None; // no flight before the hull is full; mined later, or flown to then
            }
            if let Some(p) = point
                && now.distance() > self.l.fire_from {
                let image = self.capture()?;
                if self.toward_platform(image.as_ref(), (p.0 as f64, p.1 as f64), now.distance()) {
                    self.tried.push(now.identity.clone());
                    *self.skipped.entry("by_platform".into()).or_insert(0) += 1;
                    point = None;
                }
            }
            if let Some(point) = point {
                self.prefer = None;
                return Ok(Some(Target { point: Some(point), box_: Value::Null, ..now }));
            }
        }
        let image = self.capture()?;
        let mut rows: Vec<Row> = match &image {
            Some(image) => self.world.scanned_rocks(image, &self.resources).into_iter().map(|rock| Row {
                x: rock.x as f64, y: rock.y as f64, resource: json!(rock.resource), box_: json!(rock.box_) }).collect(),
            None => Vec::new(),
        };
        let unit = image.as_ref().map_or(1., |image| image.width() as f64 / 2560.0);
        rows.retain(|row| !self.passed.iter().any(|seen| {
            (row.x - seen.point.0 as f64).powi(2) + (row.y - seen.point.1 as f64).powi(2) < (60.0 * unit).powi(2)
        }));
        if let Some(prefer) = self.prefer.take() {
            let (px, py) = point_f64(&prefer["point"]);
            rows.sort_by(|a, b| a.square(px, py).total_cmp(&b.square(px, py)));
            if rows.first().is_none_or(|row| row.square(px, py) > 60.0 * 60.0) {
                // No tint seen where the pass read the colour: click there all the same.
                rows.insert(0, Row { x: px, y: py, resource: prefer.get("resource").cloned().unwrap_or(Value::Null), box_: Value::Null });
            }
        }
        if self.l.survey > 0 && self.prefer.is_none() {
            // After a survey, the wanted rock with the most wanted ones near it on screen first: the
            // lasers then have the next rocks in reach.
            let near = |a: &Row| rows.iter().filter(|b| (a.x - b.x).powi(2) + (a.y - b.y).powi(2) < (400.0 * unit).powi(2)).count();
            let mut ranked: Vec<(usize, Row)> = rows.iter().map(|row| (near(row), row.clone())).collect();
            ranked.sort_by(|a, b| b.0.cmp(&a.0));
            rows = ranked.into_iter().map(|(_, row)| row).collect();
        }
        // One in firing range is taken at once; a farther one only once no other in view is nearer
        // (fewer and shorter flights: live in Hatir, flights 1.7-2 km long rammed rocks on the way).
        let mut nearest: Option<Target> = None;
        // This view's wanted rocks past the pick range, for transit.
        self.spot.far_wanted = self.passed.iter()
            .filter(|seen| seen.distance.as_ref().map_or(self.l.transit_range + 1.0, |d| d.as_f64().unwrap_or(0.0)) <= self.l.transit_range)
            .map(|seen| FarRow { point: seen.point, distance: seen.distance.clone().unwrap_or(Value::Null), around: 0 })
            .collect();
        for row in rows.iter().take(8) {
            if self.canceled() {
                return Ok(None);
            }
            let (x, y) = (row.x as i64, row.y as i64);
            let at = self.click(x, y, "mining_select", "left")?;
            let snapshot = self.fresh(at + 0.3, 2.0)?;
            let target = selected(snapshot.as_deref());
            let Some(target) = target.filter(|t| !self.tried.contains(&t.identity)) else {
                self.passed.push(Passed { point: (x, y), distance: None });
                continue;
            };
            let mut target = self.marker_read(target, snapshot.as_ref().unwrap().acquired_at)?;
            // A readable marker colour must agree; an unreadable one keeps the clicked colour.
            if !target.resource.is_null() && !target.resource_in(&self.resources) {
                self.tried.push(target.identity.clone());
                *self.skipped.entry("other_resource".into()).or_insert(0) += 1;
                self.passed.push(Passed { point: (x, y), distance: None });
                continue;
            }
            if target.distance() > self.l.max_target_distance {
                *self.skipped.entry("too_far".into()).or_insert(0) += 1;
                self.passed.push(Passed { point: (x, y), distance: Some(target.distance.clone()) });
                if target.distance() <= self.l.transit_range {
                    self.spot.far_wanted.push(FarRow { point: (x, y), distance: target.distance.clone(), around: 0 });
                }
                continue;
            }
            if !truthy(&Some(target.resource.clone())) {
                target.resource = row.resource.clone();
            }
            target.point = Some((x, y));
            target.box_ = row.box_.clone();
            if target.distance() <= self.l.fire_from {
                return Ok(Some(target));
            }
            if !hull_full(self.latest().as_deref()) {
                *self.skipped.entry("hull_not_full".into()).or_insert(0) += 1;
                continue; // not tried: flown to once the hull is full
            }
            if self.toward_platform(image.as_ref(), (x as f64, y as f64), target.distance()) {
                // Mined where it is, but not flown to: the flight would end near a platform.
                *self.skipped.entry("by_platform".into()).or_insert(0) += 1;
                self.passed.push(Passed { point: (x, y), distance: None });
                continue;
            }
            if nearest.as_ref().is_none_or(|n| target.distance() < n.distance()) {
                nearest = Some(target);
            }
        }
        let size = self.l.frame_size;
        let fire_from = self.l.fire_from;
        let wanted = self.spot.far_wanted.clone();
        for (index, row) in self.spot.far_wanted.iter_mut().enumerate() {
            let here = (row.point.0 as f64, row.point.1 as f64, row.distance());
            row.around = wanted.iter().enumerate().filter(|(other_index, other)| {
                *other_index != index
                    && gap(size, (other.point.0 as f64, other.point.1 as f64), other.distance(), here, 60.0) <= fire_from
            }).count() as i64;
        }
        if let Some(target) = &nearest {
            // Selected again: the approach turns toward the rock selected now.
            let (x, y) = target.point.unwrap();
            let at = self.click(x, y, "mining_select", "left")?;
            let again = selected(self.fresh(at + 0.3, 2.0)?.as_deref());
            if again.is_none_or(|again| again.identity != target.identity) {
                return Ok(None);
            }
        }
        Ok(nearest)
    }

    /// Live: the steering click beside a rock selected the station behind it.
    /// Click the rock again at once, before the turn moves it.
    fn reselect(&mut self, target: &Target) -> R<bool> {
        let snapshot = self.fresh(self.monotonic(), 2.0)?;
        let now = snapshot.as_deref().and_then(|s| selected(Some(s)));
        if now.is_some_and(|now| now.identity == target.identity) {
            return Ok(true);
        }
        let (x, y) = target.point.unwrap_or((0, 0));
        let at = self.click(x, y, "mining_reselect", "left")?;
        let now = selected(self.fresh(at + 0.3, 2.0)?.as_deref());
        Ok(now.is_some_and(|now| now.identity == target.identity))
    }

    /// Where the selected rock is now: its selection brackets. The camera follows
    /// the selected target, so the place the rock was picked at goes stale.
    fn on_screen(&mut self) -> R<Option<(i64, i64)>> {
        let image = self.capture()?;
        let scale = hud_scale(self.latest().as_deref());
        let marker = image.as_ref().and_then(|image| self.world.read_selected_marker(image, scale));
        Ok(marker.map(|b| ((b.0 + b.2).div_euclid(2), (b.1 + b.3).div_euclid(2))))
    }

    /// Right-click the rock: the ship turns toward it. Live, a left click on dark
    /// space beside it set a heading that flew past (the player saw 1350 m, then
    /// 1500 m, and turned the ship by right-clicking the asteroid).
    fn face(&mut self, target: &Target) -> R<f64> {
        let (x, y) = self.on_screen()?.or(target.point).unwrap_or((0, 0));
        self.click(x, y, "mining_face", "right")
    }

    /// Turn to the rock and fly until `stop_at` (plus the coast) is reached; G on
    /// at `fire_on`. Not closing for 3 s, it right-clicks the rock again.
    fn approach(&mut self, target: &Target, seconds: Option<f64>) -> R<String> {
        self.face(target)?;
        if !self.reselect(target)? {
            return Ok("target_lost".into());
        }
        self.sleep(self.l.turn_seconds);
        self.check_threats()?;
        self.set_moving(true);
        self.result.insert("final_stop_observed".into(), json!(false));
        self.bumped = false;
        let mut last = self.press("PageUp")?;
        let (mut best, mut best_at, mut aimed_at) = (target.distance.clone(), self.monotonic(), self.monotonic());
        let mut reaims = 0;
        let mut thrusting = true;
        let deadline = self.monotonic() + seconds.filter(|s| *s != 0.0).unwrap_or(self.l.approach_seconds);
        let mut gone: Option<f64> = None;
        while self.monotonic() < deadline {
            if self.canceled() {
                return Ok("stopped".into());
            }
            let Some(snapshot) = self.fresh(last, 2.0)? else {
                // No fresh reading for 2 s at full thrust: brake now, not at the 120 s deadline.
                // Live, the reader failed (out of memory) mid-approach and the ship flew far past.
                return Ok("readings_lost".into());
            };
            last = snapshot.acquired_at;
            if self.bumped {
                self.bumped = false;
                return Ok("rammed".into());
            }
            if hull_lost(Some(&snapshot)) {
                return Err(runtime("hull_below_half_during_approach"));
            }
            let now = selected(Some(&snapshot));
            let Some(now) = now.filter(|now| now.identity == target.identity) else {
                // Live: one unreadable frame stopped an approach 1.95 km out.
                let since = *gone.get_or_insert(snapshot.acquired_at);
                if snapshot.acquired_at - since >= self.l.lost_seconds {
                    return Ok("target_lost".into());
                }
                continue;
            };
            gone = None;
            let speed_value = field(Some(&snapshot), "speed").filter(|v| truthy(&Some(v.clone()))).unwrap_or(json!(0));
            let speed = speed_value.as_f64().unwrap_or(0.0);
            if let Some(cruise) = self.l.cruise_speed.filter(|c| *c != 0.0) {
                // PageUp/PageDown are the only throttle keys: pulse them to hold about `cruise_speed`.
                // Live in Hatir, about one approach in four at 30 m/s rammed a rock for 2500-2900.
                if thrusting && speed >= cruise {
                    self.press("PageDown")?;
                    thrusting = false;
                } else if !thrusting && speed <= 0.6 * cruise {
                    last = self.press("PageUp")?;
                    thrusting = true;
                }
            }
            if now.distance() <= self.l.fire_on && self.laser_slots.is_empty() {
                self.weapons(true)?;
            }
            // At cruise speed the ship coasts ~45 m after PageDown (live: braked at 999 m at 13.9 m/s,
            // settled at 953 m), so it brakes just inside firing range: approaches at 15 m/s took
            // 78 s each when braking at 1 km.
            let near = match self.l.cruise_speed.filter(|c| *c != 0.0) {
                None => self.l.brake_at,
                Some(_) => Some(self.l.brake_at.unwrap_or(0.0).max(self.l.fire_from - 100.0)),
            };
            if near.is_some_and(|near| now.distance() <= near)
                || now.distance() - speed * speed / (2.0 * self.l.deceleration) <= self.l.stop_at {
                self.decide("braking", vec![("distance", now.distance.clone()), ("speed", speed_value)]);
                return Ok("in_range".into());
            }
            let best_f = best.as_f64().unwrap_or(0.0);
            if now.distance() > best_f + 150.0 {
                // Thrusting away: the slow ship had not come round yet (live: 947 m grew to
                // 1179 m at 28 m/s). Cut thrust, aim again, let it turn, then thrust.
                self.press("PageDown")?;
                reaims += 1;
                self.decide("reaim", vec![("closest", best.clone()), ("now", now.distance.clone())]);
                if reaims > self.l.max_reaims {
                    // Live in Hatir: five re-aims flew from 1384 m out to 2163 m in 140 s.
                    return Ok("not_closing".into());
                }
                self.face(target)?;
                self.sleep(self.l.turn_seconds);
                last = self.press("PageUp")?;
                thrusting = true;
                (best, best_at, aimed_at) = (now.distance.clone(), self.monotonic(), self.monotonic());
                continue;
            }
            if now.distance() < best_f - 5.0 {
                (best, best_at) = (now.distance.clone(), self.monotonic());
            } else if self.monotonic() - best_at > 3.0 && self.monotonic() - aimed_at > 4.0 {
                self.face(target)?;
                aimed_at = self.monotonic();
            }
            if self.monotonic() - best_at > 12.0 {
                // Flying past or around it. Live: a rock 1217 m out was passed at
                // 1135 m and dropped; that close, mine it where the ship stops.
                let outcome = if best.as_f64().unwrap_or(0.0) <= self.l.fire_from + 100.0 { "in_range" } else { "not_closing" };
                return Ok(outcome.into());
            }
            self.publish("approaching", vec![("distance", now.distance.clone())]);
        }
        Ok("approach_timeout".into())
    }

    fn mine(&mut self, target: &Target) -> R<String> {
        self.weapons(true)?;
        let (mut hp, mut hp_at, mut last, mut gone) = (target.hp.clone(), self.monotonic(), self.monotonic(), None::<f64>);
        loop {
            if self.canceled() {
                return Ok("stopped".into());
            }
            let Some(snapshot) = self.fresh(last, 2.0)? else { continue };
            last = snapshot.acquired_at;
            if hull_lost(Some(&snapshot)) {
                return Err(runtime("hull_below_half_while_mining"));
            }
            let now = selected(Some(&snapshot));
            let Some(now) = now.filter(|now| now.identity == target.identity) else {
                let since = *gone.get_or_insert(snapshot.acquired_at);
                if snapshot.acquired_at - since >= self.l.lost_seconds {
                    let mined = field(Some(&snapshot), "asteroid_selected") == Some(Value::Bool(false));
                    return Ok(if mined { "mined" } else { "target_lost" }.into());
                }
                continue;
            };
            gone = None;
            let now_hp = num(&Some(now.hp.clone()));
            if now_hp.is_some() && (hp.is_null() || now_hp.unwrap() < hp.as_f64().unwrap_or(0.0)) {
                (hp, hp_at) = (now.hp.clone(), self.monotonic());
            } else if self.monotonic() - hp_at > self.l.stall_seconds {
                return Ok("hp_not_falling".into());
            }
            self.publish("mining", vec![("distance", now.distance.clone()), ("hp", hp.clone()), ("resource", target.resource.clone())]);
        }
    }

    /// (slot states, image) of a fresh capture, or None.
    fn slot_view(&mut self) -> R<Option<(BTreeMap<u8, SlotState>, RgbImage)>> {
        let Some(image) = self.capture()? else { return Ok(None) };
        let scale = hud_scale(self.latest().as_deref());
        let states = (self.read_slots)(&image, scale_or(scale, &image));
        Ok(Some((states, image)))
    }

    fn light(&mut self, slots: &[u8]) -> R<()> {
        for &slot in slots {
            if self.canceled() {
                break; // a stop between two presses: nothing more goes on
            }
            self.press(&slot.to_string())?;
            self.gate.light(slot);
        }
        self.weapons_state_now();
        Ok(())
    }

    /// These lasers off: the key of each one still on (it toggles).
    fn douse(&mut self, slots: &[u8], view: Option<&BTreeMap<u8, SlotState>>) -> R<()> {
        // The caller's stop gate lets the keys through while this flag is on: live, a stop
        // refused the off press and left four lasers firing.
        self.gate.cleaning.store(true, Ordering::SeqCst);
        self.weapons_state.store(true, Ordering::SeqCst);
        let outcome = (|| -> R<()> {
            for &slot in slots {
                let on = match view.filter(|v| !v.is_empty()) {
                    Some(view) => slot_state(view, slot)?.active,
                    None => self.gate.is_lit(slot),
                };
                if on {
                    self.press(&slot.to_string())?;
                }
                self.gate.unlight(slot);
            }
            Ok(())
        })();
        self.weapons_state_now();
        self.gate.cleaning.store(false, Ordering::SeqCst);
        outcome
    }

    fn lights_out(&mut self) -> R<()> {
        if !self.laser_slots.is_empty() {
            let got = self.slot_view()?;
            let slots = self.laser_slots.clone();
            self.douse(&slots, got.as_ref().map(|g| &g.0))?;
        }
        Ok(())
    }

    fn aim(&mut self, target: &Target, entry: usize, slots: &[u8]) -> R<()> {
        let rock = Rock { identity: target.identity.clone(), resource: target.resource.clone(), slots: slots.to_vec(),
                          point: target.point, since: self.monotonic(), off: 0, entry };
        self.light(slots)?;
        self.rocks.push(rock);
        self.decide("lasers_on", vec![("resource", target.resource.clone()), ("distance", json!(round_int(target.distance()))),
                                      ("slots", json!(slots))]);
        Ok(())
    }

    fn busy_rings(&mut self) -> R<BTreeSet<u8>> {
        let got = self.slot_view()?;
        let mut busy = BTreeSet::new();
        if let Some((view, _)) = &got {
            for &slot in &self.laser_slots {
                if slot_state(view, slot)?.active {
                    busy.insert(slot);
                }
            }
        }
        Ok(busy)
    }

    fn reachable(&mut self, idle: &[u8]) -> R<Vec<u8>> {
        let got = self.slot_view()?;
        let mut reach = Vec::new();
        if let Some((view, _)) = &got {
            for &slot in idle {
                if slot_state(view, slot)?.reach {
                    reach.push(slot);
                }
            }
        }
        Ok(reach)
    }

    /// The player's resource toggles as they are now (`resources_now`): live 2026-12-08 Titanium
    /// was unticked mid-run and the run went on firing on Titanium rocks until restarted.
    fn refresh_resources(&mut self) {
        // `tuple(name for name in RESOURCES if name in (resources_now() or ()))`: the toggles read
        // again for each name; one that raises leaves none.
        let now: Vec<String> = match &self.resources_now {
            Some(resources_now) => {
                let mut now = Vec::new();
                let mut failed = false;
                for name in RESOURCES {
                    match resources_now() {
                        Ok(names) if names.as_deref().unwrap_or_default().iter().any(|n| n == name) => now.push(name.to_string()),
                        Ok(_) => {}
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                if failed { Vec::new() } else { now }
            }
            None => Vec::new(),
        };
        if !now.is_empty() && now != self.resources {
            let before = self.resources.clone();
            self.decide("resources_changed", vec![("resources", json!(now)), ("before", json!(before))]);
            self.resources = now.clone();
            self.limits.insert("resources".into(), json!(now));
            self.result.insert("resources_enabled".into(), json!(now));
        }
    }

    /// The idle lasers on further scanned rocks in view, each rock taking those that reach it.
    fn fill(&mut self, mut idle: Vec<u8>, image: &RgbImage) -> R<()> {
        self.refresh_resources();
        let unit = image.width() as f64 / 2560.0;
        let taken: Vec<(f64, f64)> = self.rocks.iter().filter_map(|rock| rock.point).map(|(x, y)| (x as f64, y as f64)).collect();
        let near = |x: f64, y: f64| taken.iter().any(|&(tx, ty)| (x - tx).powi(2) + (y - ty).powi(2) < (60.0 * unit).powi(2));
        let mut rows: Vec<Row> = self.world.scanned_rocks(image, &self.resources).into_iter()
            .map(|rock| Row { x: rock.x as f64, y: rock.y as f64, resource: json!(rock.resource), box_: json!(rock.box_) })
            .filter(|row| !near(row.x, row.y)).collect();
        if let Some(prefer) = self.prefer.take() {
            // The rock a pass during the volley just scanned, where the pass read it.
            let (px, py) = point_f64(&prefer["point"]);
            if !near(px, py) {
                rows.insert(0, Row { x: px, y: py, resource: prefer.get("resource").cloned().unwrap_or(Value::Null), box_: Value::Null });
            }
        }
        for row in rows.iter().take(6) {
            if idle.is_empty() || self.canceled() {
                return Ok(());
            }
            let (x, y) = (row.x as i64, row.y as i64);
            let at = self.click(x, y, "mining_select", "left")?;
            let snapshot = self.fresh(at + 0.3, 2.0)?;
            let target = selected(snapshot.as_deref());
            let Some(target) = target.filter(|t| !self.tried.contains(&t.identity) && t.distance() <= self.l.fire_from
                                                 && !self.rocks.iter().any(|rock| rock.identity == t.identity)) else { continue };
            let mut target = self.marker_read(target, snapshot.as_ref().unwrap().acquired_at)?;
            if !target.resource.is_null() && !target.resource_in(&self.resources) {
                self.tried.push(target.identity.clone());
                continue;
            }
            self.sleep(0.4); // the slots' stripes follow the new selection
            let reach = self.reachable(&idle)?;
            if reach.is_empty() {
                continue;
            }
            if !truthy(&Some(target.resource.clone())) {
                target.resource = row.resource.clone();
            }
            target.point = Some((x, y));
            let entry = self.new_entry(&target);
            self.aim(&target, entry, &reach)?;
            idle.retain(|slot| !reach.contains(slot));
        }
        Ok(())
    }

    /// No other rock for the idle lasers after a pass: those that reach a rock already burning
    /// join it (selected by its point, no turn). Live 2026-12-04 in Hatir, five lasers sat idle
    /// for almost 3 minutes while one laser alone broke a 5400 HP rock.
    fn join(&mut self, mut idle: Vec<u8>) -> R<()> {
        let mut order: Vec<usize> = (0..self.rocks.len()).collect();
        order.sort_by(|a, b| self.rocks[*a].since.total_cmp(&self.rocks[*b].since));
        for index in order {
            let point = self.rocks[index].point;
            if idle.is_empty() || self.canceled() || point.is_none() {
                return Ok(());
            }
            let (x, y) = point.unwrap();
            let at = self.click(x, y, "mining_select", "left")?;
            let target = selected(self.fresh(at + 0.3, 2.0)?.as_deref());
            let Some(target) = target.filter(|t| t.identity == self.rocks[index].identity) else { continue };
            self.sleep(0.4); // the slots' stripes follow the new selection
            let reach = self.reachable(&idle)?;
            if reach.is_empty() {
                continue;
            }
            self.light(&reach)?;
            self.rocks[index].slots.extend(reach.iter().copied());
            let resource = self.rocks[index].resource.clone();
            self.decide("lasers_joined", vec![("resource", resource), ("distance", json!(round_int(target.distance()))),
                                              ("slots", json!(reach))]);
            idle.retain(|slot| !reach.contains(slot));
        }
        Ok(())
    }

    fn new_entry(&mut self, target: &Target) -> usize {
        self.entries.push(obj(vec![("identity", json!(target.identity)), ("resource", target.resource.clone()),
                                   ("distance", target.distance.clone()), ("hp", target.hp.clone())]));
        self.entries.len() - 1
    }

    /// `first` (selected) gets the lasers that reach it; the idle ones go on further scanned
    /// rocks in view; a rock counts as mined when its lasers go off by themselves (the game
    /// drops a laser's autofire when its target breaks). Returns when no laser is on.
    fn volley(&mut self, first: &Target, entry: usize) -> R<()> {
        // Only lasers that reach it already: the ship is not turned to the rock. Live in Hatir,
        // turning in place by big rocks twice cost about 2500 hull; the idle lasers go on other
        // rocks instead.
        // `[slot for slot in laser_slots if slot not in busy_rings()]`: the rings read again per slot.
        let mut idle = Vec::new();
        for slot in self.laser_slots.clone() {
            if !self.busy_rings()?.contains(&slot) {
                idle.push(slot);
            }
        }
        let mut reach = self.reachable(&idle)?;
        // The slots' stripes follow a new selection late: live 2026-11-27 in Hatir, each pick was
        // read 0.4 s after its click with the last rock's stripes still on, and five Water rocks
        // laser 5 reached were dropped as out_of_arcs. Read again until the stripes have settled.
        let settled = self.monotonic() + 1.;
        while reach.is_empty() && self.monotonic() < settled && !self.canceled() {
            self.sleep(0.15);
            reach = self.reachable(&idle)?;
        }
        if reach.is_empty() {
            self.tried.push(first.identity.clone());
            *self.skipped.entry("out_of_arcs".into()).or_insert(0) += 1;
            self.entries[entry].insert("outcome".into(), json!("out_of_arcs"));
            self.decide("skipped", vec![("step", json!("mining")), ("outcome", json!("out_of_arcs")),
                                        ("resource", first.resource.clone())]);
            return Ok(());
        }
        self.aim(first, entry, &reach)?;
        let mut next_fill = self.monotonic();
        self.next_scan = self.monotonic() + 2.0; // the first lasers settle on their rock first
        let mut broken: Vec<(f64, Rock)> = Vec::new(); // the yield is read off a frame taken yield_delay after the kill
        while (!self.rocks.is_empty() || !broken.is_empty()) && !self.canceled() {
            self.check_threats()?;
            let snapshot = self.latest();
            // Below half no laser key goes through (allowed): the lasers on fire on, none go on until
            // the hull is back. Live in Hatir, a ram left 2343 and the next laser key ended the run.
            let low = snapshot.is_some() && hull_lost(snapshot.as_deref());
            let taken = self.monotonic();
            let Some((view, image)) = self.slot_view()? else { continue };
            // Live, reading each yield held the loop 6 s (12 rocks: 69 s), idle lasers waiting.
            let due: Vec<(f64, Rock)> = broken.iter().filter(|(at, _)| *at <= taken).cloned().collect();
            broken.retain(|(at, _)| *at > taken);
            for (_, rock) in due {
                let slots = json!(rock.slots);
                self.read_yield(&rock.resource, rock.entry, Some(&image), vec![("slots", slots)])?;
            }
            let mut index = 0;
            while index < self.rocks.len() {
                // Off on two readings in a row: the rock broke.
                let mut active = false;
                for &slot in &self.rocks[index].slots {
                    active |= slot_state(&view, slot)?.active;
                }
                let rock = &mut self.rocks[index];
                rock.off = if !active { rock.off + 1 } else { 0 };
                let done = rock.off >= 2;
                if !done && self.world.monotonic() - rock.since <= self.l.rock_seconds {
                    index += 1;
                    continue;
                }
                let rock = self.rocks.remove(index);
                if done {
                    for slot in &rock.slots {
                        self.gate.unlight(*slot);
                    }
                    self.weapons_state_now();
                    *self.mined.entry(resource_key(&rock.resource)).or_insert(0) += 1;
                    self.last_rock = self.monotonic();
                    let at = self.time_at(1);
                    self.entries[rock.entry].insert("outcome".into(), json!("mined"));
                    self.entries[rock.entry].insert("mined_at".into(), at);
                    broken.push((self.monotonic() + self.l.yield_delay, rock));
                } else {
                    // Not breaking (out of range after all, or taken by someone): its lasers off.
                    self.douse(&rock.slots, Some(&view))?;
                    self.tried.push(rock.identity.clone());
                    *self.skipped.entry("rock_not_breaking".into()).or_insert(0) += 1;
                    self.entries[rock.entry].insert("outcome".into(), json!("rock_not_breaking"));
                    self.decide("skipped", vec![("step", json!("mining")), ("outcome", json!("rock_not_breaking")),
                                                ("resource", rock.resource.clone())]);
                }
            }
            let mut idle = Vec::new();
            for &slot in &self.laser_slots {
                if !self.gate.is_lit(slot) && !slot_state(&view, slot)?.active {
                    idle.push(slot);
                }
            }
            if !idle.is_empty() && !low && self.monotonic() >= next_fill {
                self.fill(idle, &image)?;
                next_fill = self.monotonic() + 3.0;
                // A rock whose lasers read off once is read again first: live 2026-12-05 the game
                // put a broken rock's lasers out at once, but a pass between the two readings left
                // them on the dead rock 40-110 s (six rocks in two runs).
                if !self.rocks.is_empty() && self.l.scan_while_mining && self.monotonic() >= self.next_scan
                    && !self.rocks.iter().any(|rock| rock.off != 0)
                    && self.laser_slots.iter().any(|slot| !self.gate.is_lit(*slot)) && !self.canceled() {
                    // Nothing scanned for the idle lasers: scan while the others burn (a laser keeps
                    // firing at its rock whatever is selected). Live in Hatir, passes between rocks
                    // took 262 of 820 s while every laser sat idle.
                    self.next_scan = self.monotonic() + self.l.scan_every;
                    let taken: Vec<Value> = self.rocks.iter().filter_map(|rock| rock.point).map(point_value).collect();
                    let lasers: Vec<u8> = self.gate.lit().into_iter().collect();
                    let rocks = self.rocks.len();
                    self.publish("scanning_while_mining", vec![("lasers", json!(lasers)), ("rocks", json!(rocks))]);
                    let (resources, fire_from) = (self.resources.clone(), self.l.fire_from);
                    let stop_when = move |row: &Value| {
                        row.get("status") == Some(&json!("scan_color_observed"))
                            && row.get("resource").and_then(Value::as_str).is_some_and(|r| resources.iter().any(|n| n == r))
                            && distance_or_far(row) <= fire_from
                    };
                    let outcome = self.scan_pass(Box::new(stop_when), taken)?;
                    self.learn(&outcome);
                    if let Some((view, image)) = self.slot_view()? {
                        let mut idle = Vec::new();
                        for &slot in &self.laser_slots {
                            if !self.gate.is_lit(slot) && !slot_state(&view, slot)?.active {
                                idle.push(slot);
                            }
                        }
                        if !idle.is_empty() {
                            self.fill(idle.clone(), &image)?;
                        }
                        idle.retain(|slot| !self.gate.is_lit(*slot));
                        if !idle.is_empty() && !self.rocks.is_empty() && !low {
                            self.join(idle)?;
                        }
                    }
                }
            }
            let lasers: Vec<u8> = self.gate.lit().into_iter().collect();
            let rocks = self.rocks.len();
            self.publish("mining", vec![("lasers", json!(lasers)), ("rocks", json!(rocks))]);
        }
        Ok(())
    }

    fn map_scale(&self, image: &RgbImage) -> f64 {
        scale_or(hud_scale(self.latest().as_deref()), image)
    }

    fn reset_spot(&mut self) {
        self.spot.reset();
    }

    /// In place, nothing to mine here: wait for respawns, then look all around again.
    fn wait_in_place(&mut self, rescanned: &mut bool, empty_moves: &mut i64) -> R<Flow> {
        self.decide("waiting_in_place", vec![("seconds", json!(60))]);
        self.publish("waiting_in_place", Vec::new());
        self.stop_ship()?;
        self.sleep(60.0);
        self.check_threats()?;
        self.reset_spot();
        self.last_rock = self.monotonic();
        (*rescanned, *empty_moves) = (false, 0);
        Ok(Flow::Continue)
    }

    /// The user: "when we run out of asteroids we should jump back to the same sector or
    /// beacon, that way they reset". Galaxy map (N), a click on the own sector, its card's
    /// Beacon row (free), the map closed; then the jump is waited out and the run mines on.
    /// False, the map closed, when any step does not show.
    fn beacon_jump(&mut self) -> R<bool> {
        if self.l.beacon_jumps == 0 || self.jumps >= self.l.beacon_jumps || self.no_card >= 2 || self.reread_sector().is_none() {
            return Ok(false); // two looks without the sector's card: no beacon here (Hatir lost its outpost)
        }
        if self.jumps != 0 && self.total_mined() == self.jumped_with {
            // The last jump gave no rock: live in Hatir, the beacon sat in open space 7 km from the
            // belt, and every jump would land there again.
            self.decide("beacon_jump", vec![("done", json!(false)), ("reason", json!("last_jump_gave_no_rock"))]);
            return Ok(false);
        }
        self.press("N")?;
        self.sleep(self.l.map_settle);
        let image = self.capture()?;
        let open = self.world.map_shown(image.as_ref());
        self.set_galaxy_open(open);
        let sector = self.sector();
        let point = if open { self.world.sector_point(image.as_ref(), sector.as_deref()) } else { None };
        let mut card = None;
        if let Some((x, y)) = point {
            self.click(x, y, "galaxy_own_sector", "left")?;
            self.sleep(self.l.map_settle);
            card = self.capture()?;
        }
        let scale = image.as_ref().map(|image| self.map_scale(image));
        if !self.world.card_shown(card.as_ref(), point, scale) {
            self.no_card += 1;
            self.decide("beacon_jump", vec![("done", json!(false)), ("map", json!(open)), ("sector", json!(sector)),
                                            ("card", json!(false))]);
            if open && !self.close_galaxy()? {
                return Err(runtime("galaxy_map_left_open"));
            }
            return Ok(false);
        }
        let Some(row) = self.world.beacon_point(card.as_ref(), point, scale) else {
            self.decide("beacon_jump", vec![("done", json!(false)), ("sector", json!(sector)), ("card", json!(true)),
                                            ("row", Value::Null)]);
            if !self.close_galaxy()? {
                return Err(runtime("galaxy_map_left_open"));
            }
            return Ok(false);
        };
        self.click(row.0, row.1, "galaxy_jump_beacon", "left")?;
        self.jumps += 1;
        self.jumped_with = self.total_mined();
        self.decide("beacon_jump", vec![("done", json!(true)), ("sector", json!(sector)), ("row", point_value(row)),
                                        ("jumps", json!(self.jumps))]);
        self.sleep(self.l.map_settle);
        let image = self.capture()?;
        if self.world.map_shown(image.as_ref()) && !self.close_galaxy()? {
            return Err(runtime("galaxy_map_left_open"));
        }
        self.set_galaxy_open(false);
        // The jump charges, then moves the ship; frames of the first one are kept to learn it.
        let folder = self.diagnostic.directory.join(format!("jump-{:02}", self.jumps));
        let until = self.monotonic() + self.l.jump_seconds;
        let mut shot = 0;
        while self.monotonic() < until && !self.canceled() {
            self.sleep(3.);
            let frame_now = self.capture()?;
            if self.jumps == 1 && shot < 15
                && let Some(frame_now) = &frame_now {
                if std::fs::create_dir_all(&folder).is_ok() {
                    let _ = frame_now.save(folder.join(format!("{shot:02}.png")));
                }
                shot += 1;
            }
            let seconds = round_int(until - self.monotonic());
            self.publish("jumping", vec![("seconds", json!(seconds))]);
        }
        // A new place: the rocks are unscanned again, and the dry-field clock starts over.
        self.reset_spot();
        self.prefer = None;
        self.tried.clear();
        self.last_rock = self.monotonic();
        self.guard.hull.clear();
        self.guard.drain.clear();
        Ok(true)
    }

    fn sector(&self) -> Option<String> {
        self.result.get("sector").and_then(Value::as_str).map(str::to_string)
    }

    /// Nothing in reach here: fly to the nearest wanted rock this view showed scanned past the pick
    /// range, else the nearest rock this view's scan pass saw beyond the scanner (up to
    /// `transit_range`), at cruise speed, and mine on there; tried before a beacon
    /// jump. Live in Hatir, the beacon sat in open space 7 km from the belt, and a dry field beside
    /// scanned rocks 1.5-2.5 km off jumped there. Not twice without a rock between. `within`: only
    /// wanted rocks this near (a slight move), no unscanned ones. Never in place: live 2026-12-24
    /// the fresh-scan transit set off 3.7 km from the user's Hatir spot.
    fn transit(&mut self, within: Option<f64>) -> R<bool> {
        if self.l.in_place || self.l.transit_range == 0.0 || self.transits != 0 && self.total_mined() == self.transited_with {
            return Ok(false);
        }
        // Wanted rocks this view showed scanned go first (live in Hatir: three Tylium rocks at 2.6 km
        // stood in view while the run ended no_rocks_in_view), then the unscanned ones past the scanner.
        // The one with the most wanted rocks around it first (the user, 2026-11-28: scan more, then
        // move slightly where there is most to mine).
        let reach = within.filter(|w| *w != 0.0).unwrap_or(self.l.transit_range);
        let pick = |found: &[FarRow]| -> Vec<FarRow> {
            let mut rows: Vec<FarRow> = found.iter()
                .filter(|row| self.l.max_target_distance < row.distance() && row.distance() <= reach).cloned().collect();
            rows.sort_by(|a, b| (-a.around).cmp(&-b.around).then(a.distance().total_cmp(&b.distance())));
            rows.truncate(3);
            rows
        };
        let mut rows = pick(&self.spot.far_wanted);
        if within.filter(|w| *w != 0.0).is_none() {
            rows.extend(pick(&self.spot.far));
        }
        for row in rows {
            if self.canceled() {
                return Ok(false);
            }
            let at = self.click(row.point.0, row.point.1, "mining_transit_select", "left")?;
            let target = selected(self.fresh(at + 0.3, 2.0)?.as_deref());
            let Some(target) = target.filter(|t| t.distance() > self.l.max_target_distance) else { continue };
            if !target.resource.is_null() && !target.resource_in(&self.resources) {
                continue; // a marker that reads another resource: not flown to
            }
            let image = self.capture()?;
            if self.toward_platform(image.as_ref(), (row.point.0 as f64, row.point.1 as f64), target.distance()) {
                *self.skipped.entry("by_platform".into()).or_insert(0) += 1;
                continue;
            }
            if !self.regenerate()? {
                return Ok(false);
            }
            self.transits += 1;
            self.transited_with = self.total_mined();
            self.decide("transit", vec![("distance", json!(round_int(target.distance())))]);
            let seconds = target.distance() / (0.6 * self.l.cruise_speed.filter(|c| *c != 0.0).unwrap_or(30.0)) + 60.0;
            let flight = Target { point: Some(row.point), box_: Value::Null, ..target };
            let outcome = self.approach(&flight, Some(seconds))?;
            self.stop_ship()?;
            let rest = selected(self.latest().as_deref());
            self.decide("transit_end", vec![("outcome", json!(outcome)), ("distance", rest.map_or(Value::Null, |r| r.distance))]);
            self.reset_spot();
            self.spot.far.clear();
            self.spot.far_wanted.clear();
            self.last_rock = self.monotonic();
            return Ok(true);
        }
        Ok(false)
    }

    /// The sector off the top bar now, before the map hides it. Live 2026-11-27 the start's read
    /// took "H?I? ? ??" for Hatir (its "H?IR" a minute later), the map had no such circle, and
    /// every reset jump of the run was skipped; a failed read keeps the last one.
    fn reread_sector(&mut self) -> Option<String> {
        if let Ok(Some(image)) = self.capture() {
            let read = self.world.read_sector(&image).filter(|s| !s.is_empty());
            let sector = read.map(Value::String).or_else(|| self.result.get("sector").cloned()).unwrap_or(Value::Null);
            self.result.insert("sector".into(), sector);
        }
        self.sector()
    }

    /// The field ran dry: the user resets it with a beacon jump from the galaxy map. The jump
    /// is not built yet, so the map (N) is opened, kept as galaxy-map.png to measure it from, and
    /// closed again (N, else Escape).
    fn look_at_galaxy(&mut self) -> R<()> {
        if !self.l.galaxy_look {
            return Ok(());
        }
        self.press("N")?;
        self.sleep(self.l.map_settle);
        let image = self.capture()?;
        let shown = self.world.map_shown(image.as_ref());
        self.set_galaxy_open(shown);
        if let Some(image) = &image {
            let _ = image.save(self.diagnostic.directory.join("galaxy-map.png")); // evidence only
        }
        let sector = self.sector();
        let point = if shown { self.world.sector_point(image.as_ref(), sector.as_deref()) } else { None };
        if let Some((x, y)) = point {
            // The sector's card (distance, Jump to: Sector / Beacon), to measure the jump from.
            self.click(x, y, "galaxy_own_sector", "left")?;
            self.sleep(self.l.map_settle);
            if let Some(card) = self.capture()? {
                let _ = card.save(self.diagnostic.directory.join("galaxy-card.png"));
            }
        }
        let closed = if shown { self.close_galaxy()? } else { true };
        self.decide("galaxy_map", vec![("shown", json!(shown)), ("closed", json!(closed)), ("sector", json!(sector)),
                                       ("clicked", point.map_or(Value::Null, point_value))]);
        if !closed {
            return Err(runtime("galaxy_map_left_open"));
        }
        Ok(())
    }

    /// N closes the map, else Escape; True once it is gone. Looked at first: live in Hatir after
    /// its outpost retreated, the click on the own sector closed the map, N opened it again and
    /// Escape left it open.
    fn close_galaxy(&mut self) -> R<bool> {
        for key in [None, Some("N"), Some("Escape")] {
            if let Some(key) = key {
                self.press(key)?;
                self.sleep(self.l.map_settle);
            }
            let image = self.capture()?;
            if !self.world.map_shown(image.as_ref()) {
                self.set_galaxy_open(false);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// One visible scan pass from here; `stop_when(row)` ends it on a rock to mine now.
    fn scan_pass(&mut self, stop_when: Box<dyn Fn(&Value) -> bool + Send>, skip: Vec<Value>) -> R<Value> {
        self.wait_focus(false)?;
        self.dialog_wait()?;
        let scans = self.result["scans"].as_i64().unwrap_or(0);
        let mut all_skip = self.spot.skip.clone();
        all_skip.extend(skip);
        let rewards = self.rewards.clone();
        let on_image = Arc::new(move |image: Option<&RgbImage>, taken: f64| {
            rewards.lock().unwrap_or_else(|e| e.into_inner()).offer(image, taken)
        });
        let outcome = (self.pass_runner)(PassRequest {
            directory: self.output.join(format!("scan-{:03}", scans + 1)), colour_within: self.l.fire_from, skip: all_skip,
            scan_within: self.l.scan_reach, stop_when, on_image,
        })?;
        self.result.insert("scans".into(), json!(scans + 1));
        Ok(outcome)
    }

    /// What a pass found: the nearest wanted rock to try first (prefer), and the points to
    /// leave from this spot.
    fn learn(&mut self, outcome: &Value) {
        let empty = Vec::new();
        let rows = outcome.get("visible_scan").filter(|v| truthy(&Some((*v).clone())))
            .and_then(|v| v.get("rows")).and_then(Value::as_array).unwrap_or(&empty);
        let status = |row: &Value| row.get("status").and_then(Value::as_str).unwrap_or("").to_string();
        let wanted = |row: &Value| row.get("resource").and_then(Value::as_str).is_some_and(|r| self.resources.iter().any(|n| n == r));
        let near: Vec<&Value> = rows.iter().filter(|row| ["scan_color_observed", "already_scanned"].contains(&status(row).as_str())
            && truthy(&row.get("point").cloned()) && wanted(row) && matches!(row.get("distance"), Some(Value::Number(_)))).collect();
        let mut prefer: Option<&Value> = None;
        for row in near {
            if prefer.is_none_or(|p| row["distance"].as_f64() < p["distance"].as_f64()) {
                prefer = Some(row);
            }
        }
        self.prefer = prefer.cloned();
        // Learnt here: points with nothing on them, rocks not wanted, out of reach, or empty
        // (no colour after the Z presses). Live, each pass re-clicked the same ones.
        let learnt: Vec<Value> = rows.iter().filter(|row| truthy(&row.get("point").cloned()) && (
            ["selection_unverified", "scan_sent_result_unverified", "beyond_reach", "outside_scanner_range"].contains(&status(row).as_str())
            || ["already_scanned", "scan_color_observed"].contains(&status(row).as_str()) && !wanted(row)))
            .map(|row| row["point"].clone()).collect();
        self.spot.skip.extend(learnt);
        let far: Vec<&Value> = rows.iter().filter(|row| status(row) == "outside_scanner_range" && truthy(&row.get("distance").cloned())).collect();
        self.spot.far = far.iter().filter(|row| truthy(&row.get("point").cloned()))
            .map(|row| FarRow { point: point_of(&row["point"]).unwrap_or((0, 0)), distance: row["distance"].clone(), around: 0 }).collect();
        self.spot.scanned += rows.iter().filter(|row| ["scan_color_observed", "already_scanned"].contains(&status(row).as_str())).count() as i64;
        self.spot.surveyed += rows.iter().filter(|row| ["scan_color_observed", "already_scanned", "scan_sent_result_unverified"]
            .contains(&status(row).as_str())).count() as i64;
        let found = rows.iter().filter(|row| status(row) == "scan_color_observed").count();
        let far = far.len();
        self.decide("scanned", vec![("found", json!(found)), ("far", json!(far))]);
    }

    fn turn_target(&mut self, toward: Toward, image: &RgbImage) -> Option<Value> {
        match toward {
            Toward::Turn => self.world.turn_point(image),
            Toward::Darkest => self.world.darkest_turn_point(image),
            Toward::Pitch => self.world.pitch_point(image, self.spot.pitches == 0),
        }
    }

    /// Turn the stopped ship to the next view: a click on empty space at the edge
    /// (`toward(image)` picks it), then wait for the view to change and hold still for
    /// the next pass. False when the view did not change (the camera may be held on a
    /// selected target): the caller moves instead of turning in circles.
    fn turn(&mut self, toward: Toward, released: bool) -> R<bool> {
        let image = self.capture()?;
        let point = image.as_ref().and_then(|image| self.turn_target(toward, image));
        let Some(point) = point else {
            self.decide("turn_failed", vec![("reason", json!("no_clear_space_to_click"))]);
            return Ok(false);
        };
        let before = self.world.view_fingerprint(image.as_ref());
        if self.spot.first.is_none() {
            self.spot.first = before.clone();
        }
        self.publish("turning", Vec::new());
        // Right-click: it sets the ship's orientation, also while stopped. Live, left clicks on
        // empty space barely turned the stopped line ship in ten minutes.
        let (x, y) = (point["x"].as_i64().unwrap_or(0), point["y"].as_i64().unwrap_or(0));
        self.click(x, y, "mining_turn", "right")?;
        let (mut changed, mut last, mut still): (bool, Option<Vec<u8>>, i64) = (false, None, 0);
        let deadline = self.monotonic() + self.l.turn_settle;
        while self.monotonic() < deadline && !self.canceled() {
            self.sleep(0.3);
            let image = self.capture()?;
            let current = self.world.view_fingerprint(image.as_ref());
            changed = changed || !self.world.same_view(before.as_deref(), current.as_deref());
            still = if last.is_some() && self.world.same_view(last.as_deref(), current.as_deref()) { still + 1 } else { 0 };
            last = current;
            if changed && still >= 2 {
                break;
            }
        }
        if truthy(&field(self.latest().as_deref(), "speed")) {
            self.set_moving(true); // the click set the ship moving: stop it before scanning
            self.stop_ship()?;
        }
        if !changed && !released && field(self.latest().as_deref(), "distance").is_some() {
            // The game's Target camera holds on a selection (live: in empty sky the turn left
            // the view as it was, twice, and the run ended). C drops it; turn once more.
            self.press("C")?;
            self.decide("selection_dropped", Vec::new());
            return self.turn(toward, true);
        }
        if !changed {
            self.decide("turn_failed", vec![("reason", json!("view_did_not_change"))]);
            return Ok(false);
        }
        self.spot.turns += 1;
        self.spot.skip.clear(); // a new view: the points learnt are elsewhere now
        let around = self.world.same_view(self.spot.first.as_deref(), last.as_deref());
        self.decide("turned", vec![("view", json!(self.spot.turns + 1)), ("around", json!(around))]);
        Ok(!around)
    }

    /// A dry field with no far rock and no beacon: fly up to `move_on_distance` toward the
    /// densest rocks in view and mine on there. False once `move_ons` moves in a row gave no rock,
    /// or when no view all around shows a cluster clear of platforms.
    fn move_on(&mut self) -> R<bool> {
        let total = self.total_mined();
        if total != self.moved_on.1 {
            self.moved_on = (0, total); // a rock since the last move: the count starts over
        }
        if self.moved_on.0 >= self.l.move_ons {
            self.decide("move_on", vec![("done", json!(false)), ("reason", json!("moves_without_rock")),
                                        ("moves", json!(self.moved_on.0))]);
            return Ok(false);
        }
        if !self.regenerate()? {
            return Ok(false);
        }
        self.reset_spot(); // look all around from this view
        while !self.roam(Some(self.l.move_on_distance))? {
            // Live 2026-12-28 in Exrun: a yellow label 3.8 km ahead in the one view tried ended the
            // run, the other views never looked at.
            if self.canceled() || self.spot.turns >= self.l.turn_views || !self.turn(Toward::Turn, false)? {
                let turns = self.spot.turns;
                self.decide("move_on", vec![("done", json!(false)), ("reason", json!("no_cluster_in_view")),
                                            ("turns", json!(turns))]);
                return Ok(false);
            }
            self.check_threats()?;
        }
        self.moved_on.0 += 1;
        self.decide("move_on", vec![("done", json!(true)), ("moves", json!(self.moved_on.0))]);
        self.last_rock = self.monotonic();
        Ok(true)
    }

    fn heading(&mut self, image: &RgbImage) -> Option<Value> {
        let world = self.world.clone();
        world.dense_heading(image, &mut *self.choose).filter(|h| truthy(&Some(h.clone())))
    }

    /// Fly up to `distance` (`roam_distance`) toward a cluster of rocks picked at random (any
    /// field will do: rocks are everywhere); distance from the HUD speed.
    fn roam(&mut self, distance: Option<f64>) -> R<bool> {
        let distance = distance.filter(|d| *d != 0.0).unwrap_or(self.l.roam_distance);
        let image = self.capture()?;
        let mut heading = image.as_ref().and_then(|image| self.heading(image));
        if let (Some(found), Some(image)) = (heading.clone(), image.as_ref())
            && self.toward_platform(Some(image), xy(&found), distance) {
            // Another cluster, once: none (or the same) and this view has no move.
            let again = self.heading(image);
            heading = match again {
                Some(again) if xy(&again) != xy(&found) && !self.toward_platform(Some(image), xy(&again), distance) => Some(again),
                _ => None,
            };
            if heading.is_none() {
                self.decide("platform_ahead", Vec::new());
                return Ok(false);
            }
        }
        let Some(Value::Object(mut heading)) = heading else {
            // No rocks to fly toward: flying straight ahead left the field (live, three moves
            // took the ship from 4 to 5.2 km off the nearest rock). The run ends instead.
            return Ok(false);
        };
        heading.insert("kind".into(), json!("random_rocks"));
        let heading = Value::Object(heading);
        let (x, y) = (heading["x"].as_i64().unwrap_or(0), heading["y"].as_i64().unwrap_or(0));
        self.click(x, y, "mining_roam_heading", "right")?;
        self.reset_spot();
        self.sleep(self.l.turn_seconds);
        self.check_threats()?;
        self.set_moving(true);
        self.result.insert("final_stop_observed".into(), json!(false));
        self.bumped = false;
        let (mut last, mut travelled, mut speed) = (self.press("PageUp")?, 0., 0.);
        let moves = self.result["moves"].as_i64().unwrap_or(0) + 1;
        self.result.insert("moves".into(), json!(moves));
        let deadline = self.monotonic() + self.l.approach_seconds;
        while self.monotonic() < deadline && travelled < distance - 150.0 {
            if self.canceled() {
                break;
            }
            let Some(snapshot) = self.fresh(last, 2.0)? else { continue };
            if self.bumped {
                self.bumped = false;
                break;
            }
            if hull_lost(Some(&snapshot)) {
                return Err(runtime("hull_below_half_while_moving"));
            }
            let reading = num(&field(Some(&snapshot), "speed"));
            speed = reading.filter(|r| *r >= 0.0).unwrap_or(speed);
            travelled += speed * (snapshot.acquired_at - last);
            last = snapshot.acquired_at;
            self.publish("roaming", vec![("travelled_m", json!(round_int(travelled))), ("heading", heading.clone())]);
        }
        self.stop_ship()?;
        let roams = self.result.entry("roams").or_insert_with(|| json!([]));
        if let Value::Array(roams) = roams {
            roams.push(json!({"heading": heading, "travelled_m": round_int(travelled)}));
        }
        self.decide("roamed", vec![("heading", heading["kind"].clone()), ("travelled_m", json!(round_int(travelled)))]);
        Ok(true)
    }

    /// Credits this rock with its line off the combat log ("+ 7873 X Tylium"), or takes it off
    /// the mined count when there is none: its lasers went off but it paid nothing (live
    /// 2026-12-06 in Hatir: the ship turned onto a second rock, the first left the laser's reach,
    /// and the game's counters rose by the second rock's line alone). `image`: a capture taken
    /// `yield_delay` or more after the kill (the volley's own), else one is waited for.
    fn read_yield(&mut self, resource: &Value, entry: usize, image: Option<&RgbImage>, details: Vec<(&str, Value)>) -> R<()> {
        let captured;
        let image = match image {
            Some(image) => Some(image),
            None => {
                self.publish("collecting", vec![("resource", resource.clone())]);
                self.sleep(self.l.yield_delay);
                captured = self.capture()?;
                captured.as_ref()
            }
        };
        if let Some(image) = image {
            self.rewards().see(image);
        }
        let key = resource_key(resource);
        let claimed = self.rewards().claim(&key);
        let Some(line) = claimed else {
            decrement(&mut self.mined, &key);
            *self.skipped.entry("no_reward".into()).or_insert(0) += 1;
            self.entries[entry].insert("outcome".into(), json!("no_reward"));
            let mut detail = vec![("step", json!("mining")), ("outcome", json!("no_reward")), ("resource", resource.clone())];
            detail.extend(details);
            self.decide("skipped", detail);
            return Ok(());
        };
        // The log names what the rock paid; its scan colour can misread (live: Water as Tylium).
        let paid = line.item.clone().filter(|item| !item.is_empty()).unwrap_or_else(|| key.clone());
        *self.yields.entry(paid.clone()).or_insert(0) += line.amount;
        if paid != key {
            *self.mined.entry(key.clone()).or_insert(0) -= 1;
            *self.mined.entry(paid.clone()).or_insert(0) += 1;
            if self.mined.get(&key) == Some(&0) {
                self.mined.shift_remove(&key);
            }
        }
        let entry = &mut self.entries[entry];
        entry.insert("resource".into(), json!(paid));
        entry.insert("scanned_as".into(), resource.clone());
        entry.insert("yield".into(), json!(line.amount));
        let mut detail = vec![("resource", json!(paid)), ("amount", json!(line.amount))];
        detail.extend(details);
        self.decide("mined", detail);
        Ok(())
    }

    /// The run's start: a map left open closed, the sector read, the dispatcher started, a moving
    /// ship braked and the Combat Log tab shown.
    fn start(&mut self, factory: DispatcherFactory) -> R<()> {
        self.diagnostic.attach(None, None, None, Some(Arc::new(Requests(self.backend.clone()))), None)
            .map_err(|e| runtime(e))?;
        let mut factory = Some(factory);
        let image = self.capture()?;
        if self.world.map_shown(image.as_ref()) {
            // Left open (live: a closing N refused), it hides the HUD: nothing reads until it closes.
            self.set_galaxy_open(true);
            self.start_dispatcher(factory.take().unwrap())?;
            let closed = self.close_galaxy()?;
            self.decide("galaxy_map_closed_at_start", vec![("closed", json!(closed))]);
            self.sleep(1.);
        }
        // The sector off the top bar, for the stats per sector (stats.py).
        let sector = match self.capture() {
            Ok(Some(image)) => self.world.read_sector(&image).map_or(Value::Null, Value::String),
            _ => Value::Null,
        };
        self.result.insert("sector".into(), sector);
        if let Some(factory) = factory.take() {
            self.start_dispatcher(factory)?;
        }
        let speed = field(self.latest().as_deref(), "speed");
        if num(&speed) != Some(0.0) {
            // The user: starting should be dead simple. A moving ship brakes here; a hull under
            // half is mended at the top of the loop. Live 2026-11-26, right after a dashboard
            // restart the speed did not read on a stopped ship, and waiting for a 0 ended the run
            // (stop_not_observed): unread, one PageDown (nothing when stopped) and on; scan passes
            // still wait for a still view.
            self.decide("braking_at_start", vec![("speed", opt(speed.clone()))]);
            if num(&speed).is_some() {
                self.set_moving(true);
                self.stop_ship()?;
            } else {
                self.press("PageDown")?;
            }
        }
        // rewards.switch(capture, lambda x, y: click(x, y, "combat_log_tab")), a step at a time: the
        // run's captures inside it offer to the log too.
        let first = self.offered_capture();
        // Each step locks the log on its own: the clicks and captures between them offer to it.
        let read = self.rewards().switch_read(first);
        if let Some((x, y)) = read {
            let clicked = self.tab_click(x, y);
            let went = self.rewards().switch_clicked(clicked);
            if went {
                self.rewards().settle();
                let second = self.offered_capture();
                self.rewards().switch_done(second);
            }
        }
        Ok(())
    }

    /// The reward log, shared with a scan pass's `on_image`.
    fn rewards(&self) -> std::sync::MutexGuard<'_, Box<dyn Rewards>> {
        self.rewards.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The run's capture (offered to the reward log) for the log's own call to read.
    fn offered_capture(&mut self) -> Result<Option<RgbImage>, String> {
        self.capture().map_err(|e| e.described())
    }

    fn start_dispatcher(&mut self, factory: DispatcherFactory) -> R<()> {
        let dispatcher = factory(self.backend.clone(), self.diagnostic.clone())?;
        self.dispatcher = Some(dispatcher.clone());
        self.diagnostic.attach_dispatcher(Arc::new(Delivered(dispatcher.clone())));
        dispatcher.start()?;
        Ok(())
    }

    /// rewards.ensure(capture): the tab clicked once it reads, when it did not at the start.
    fn ensure_tab(&mut self) {
        let pending = self.rewards().pending();
        if !pending {
            return;
        }
        let image = self.offered_capture();
        let read = self.rewards().ensure_read(image);
        if let Some((x, y)) = read {
            let clicked = self.tab_click(x, y);
            self.rewards().ensure_clicked(clicked);
        }
    }

    /// `lambda x, y: click(x, y, "combat_log_tab")`, its error as the log keeps it.
    fn tab_click(&mut self, x: i64, y: i64) -> Result<(), String> {
        self.click(x, y, "combat_log_tab", "left").map(|_| ()).map_err(|e| e.described())
    }

    /// The loop: choose, approach, mine; scan, turn, move when nothing is in reach.
    fn body(&mut self) -> R<()> {
        let (mut rescanned, mut empty_moves, mut restarts) = (false, 0i64, 0i64);
        let mut broke = false;
        while !self.canceled() && self.l.targets.is_none_or(|limit| self.entries.len() < limit) {
            match self.step(&mut rescanned, &mut empty_moves, &mut restarts) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Break) => {
                    broke = true;
                    break;
                }
                Err(Fault::Threat(exc)) => {
                    // A yellow label far enough off: retreat, then mine on where the flight ended. Live in
                    // Hatir, interdiction platforms (the split-triangle icon) sit still; a retreat
                    // leaves them behind.
                    if !exc.marker.as_ref().is_some_and(is_yellow) || self.resumed >= self.l.yellow_resumes || self.canceled() {
                        return Err(Fault::Threat(exc));
                    }
                    self.resumed += 1;
                    self.decide("threat", vec![("reason", json!(exc.reason)), ("resumed", json!(self.resumed))]);
                    self.retreat(exc.marker.clone())?;
                    self.guard.on = true;
                    self.guard.looked = 0.;
                    self.guard.enemies.clear();
                    self.guard.hull.clear();
                    self.guard.drain.clear();
                    self.stop_ship()?;
                    if self.reason() == "destroyed" {
                        broke = true;
                        break;
                    }
                    self.reset_spot();
                    (rescanned, empty_moves) = (false, 0);
                    self.current = Value::Null;
                }
                Err(other) => return Err(other),
            }
        }
        if !broke {
            let reason = if self.canceled() { "stopped" } else { "target_limit_reached" };
            self.set_result("recorded", reason);
        }
        if self.reason() == "not_started" {
            self.set_result("recorded", "stopped");
        }
        Ok(())
    }

    /// One turn of the loop.
    fn step(&mut self, rescanned: &mut bool, empty_moves: &mut i64, restarts: &mut i64) -> R<Flow> {
        // No wait for energy: the user mines on low energy, which comes back in the breaks.
        self.check_threats()?;
        if !hull_ok_now(self.latest().as_deref()) && !self.mend()? {
            return Ok(Flow::Break);
        }
        self.publish("choosing", Vec::new());
        self.refresh_resources();
        self.ensure_tab();
        // A survey with views left scans this one before it picks: live 2026-12-15, after its
        // first turn rocks tinted earlier were in view and it engaged at 13 of 25.
        let surveying = self.l.survey > 0 && self.spot.surveyed < self.l.survey && self.spot.turning
            && self.spot.turns < self.l.turn_views && !*rescanned;
        let picked = if surveying { None } else { self.pick_target()? };
        let Some(target) = picked else {
            let now = self.monotonic();
            if now - self.last_rock > self.l.dry_seconds {
                // The user: when we run out of asteroids, jump to the beacon (they reset); with
                // no beacon, move on in the sector.
                self.decide("field_dry", vec![("minutes", float(round_to((now - self.last_rock) / 60.0, 1)))]);
                if self.l.in_place {
                    return self.wait_in_place(rescanned, empty_moves);
                }
                if self.transit(None)? || self.beacon_jump()? || self.move_on()? {
                    (*rescanned, *empty_moves) = (false, 0);
                    return Ok(Flow::Continue);
                }
                self.look_at_galaxy()?;
                self.set_result("recorded", "field_dry");
                return Ok(Flow::Break);
            }
            if *rescanned {
                // Wanted rocks this fresh pass scanned past the reach: fly there now, while the
                // view still shows them (a turn leaves them behind). A slight move: within the
                // scanner's reach (tint stays on rocks scanned before, up to 10 km off).
                if !self.spot.far_wanted.is_empty() && self.transit(Some(self.l.scan_reach))? {
                    (*rescanned, *empty_moves) = (false, 0);
                    return Ok(Flow::Continue);
                }
                // Look all around before flying anywhere: moves cost more time than turns.
                if self.spot.turning && self.spot.turns < self.l.turn_views {
                    if self.turn(Toward::Turn, false)? {
                        *rescanned = false;
                        return Ok(Flow::Continue);
                    }
                    self.spot.turning = false; // all around, or turning does not change the view here
                }
                if self.l.in_place {
                    return self.wait_in_place(rescanned, empty_moves);
                }
                if *empty_moves >= self.l.roam_moves {
                    if self.transit(None)? || self.beacon_jump()? || self.move_on()? {
                        (*rescanned, *empty_moves) = (false, 0);
                        return Ok(Flow::Continue);
                    }
                    self.look_at_galaxy()?;
                    self.set_result("recorded", "no_targets_in_reach");
                    return Ok(Flow::Break);
                }
                if !self.regenerate()? {
                    return Ok(Flow::Break);
                }
                self.decide("none_after_scan", vec![("moves", json!(*empty_moves + 1)), ("turns", json!(self.spot.turns)),
                                                    ("scanned", json!(self.spot.scanned))]);
                if !self.roam(None)? {
                    // No cluster on this plane: pitch up, then down twice (back, then below),
                    // looking all around after each. Live, eight turns showed empty sky while
                    // big rocks sat above the view.
                    if self.spot.pitches < 3 && self.turn(Toward::Pitch, true)? {
                        self.spot.pitches += 1;
                        (self.spot.turns, self.spot.first, self.spot.turning) = (0, None, true);
                        self.decide("pitched", vec![("up", json!(self.spot.pitches == 1))]);
                        *rescanned = false;
                        return Ok(Flow::Continue);
                    }
                    // Live 2026-12-29 in Exrun: the beacon stood 3-5 km from a belt in view, and the run
                    // ended here without the move on the other two endings try.
                    if self.transit(None)? || self.beacon_jump()? || self.move_on()? {
                        (*rescanned, *empty_moves) = (false, 0);
                        return Ok(Flow::Continue);
                    }
                    self.look_at_galaxy()?;
                    self.set_result("recorded", "no_rocks_in_view");
                    return Ok(Flow::Break);
                }
                *empty_moves += 1;
                *rescanned = false;
                return Ok(Flow::Continue);
            }
            self.decide("no_scanned_rock", Vec::new());
            let image = self.capture()?;
            if let Some(image) = &image
                && self.world.too_bright(image) && self.spot.dark_turns < 3 {
                // Bright nebula or rock behind the HUD: no reading holds there. Face darker sky first.
                self.spot.dark_turns += 1;
                let (brightness, card) = (self.world.view_brightness(image), self.world.card_brightness(image));
                self.decide("darker_view", vec![("brightness", json!(brightness)), ("card", json!(card))]);
                if self.turn(Toward::Darkest, false)? {
                    return Ok(Flow::Continue);
                }
            }
            self.publish("scanning", Vec::new());
            // A wanted rock scanned in firing range ends the pass: mine it now, scan the rest later.
            // A survey scans the whole view instead.
            let (resources, fire_from, survey) = (self.resources.clone(), self.l.fire_from, self.l.survey > 0);
            let stop_when = move |row: &Value| {
                !survey && row.get("resource").and_then(Value::as_str).is_some_and(|r| resources.iter().any(|n| n == r))
                    && distance_or_far(row) <= fire_from
            };
            let outcome = self.scan_pass(Box::new(stop_when), Vec::new())?;
            let reason = outcome.get("reason").cloned().unwrap_or(Value::Null);
            if crate::pyjson::py_str(&reason).contains("not foreground") && !self.canceled() {
                self.decide("scan_again", vec![("reason", json!("game_not_in_front"))]);
                return Ok(Flow::Continue); // the pass lost the game's focus: wait for it and scan again
            }
            if reason == json!("dialog_open") && !self.canceled() {
                self.dialog_wait()?;
                return Ok(Flow::Continue);
            }
            if (reason == json!("view_changed_restart_scan") || reason == json!("fresh_stopped_scene_with_half_hull_required"))
                && *restarts < 3 && !self.canceled() {
                // Live: a passing ship ended the pass after one rock, and a pass that
                // could not read a still scene was refused; both times the run roamed
                // away from rocks it had not scanned.
                *restarts += 1;
                self.decide("scan_again", vec![("reason", reason)]);
                self.sleep(1.);
                return Ok(Flow::Continue);
            }
            *restarts = 0;
            self.learn(&outcome);
            *rescanned = true;
            if reason == json!("cancel_requested") {
                return Ok(Flow::Break);
            }
            if self.l.survey > 0 && self.spot.surveyed < self.l.survey && self.spot.turning && self.spot.turns < self.l.turn_views {
                // The survey goes on in the next view: choose once enough rocks here are scanned.
                self.decide("surveying", vec![("surveyed", json!(self.spot.surveyed)), ("of", json!(self.l.survey))]);
                if self.turn(Toward::Turn, false)? {
                    *rescanned = false;
                    return Ok(Flow::Continue);
                }
                self.spot.turning = false;
            }
            // Far rocks in this view, nothing wanted found, no rock for half the dry time:
            // fly there now, while the pass's points still match the view (a turn makes
            // them stale; live, the last views before a dry end showed none).
            if !self.l.in_place && (!self.spot.far.is_empty() || !self.spot.far_wanted.is_empty()) && self.prefer.is_none()
                && self.monotonic() - self.last_rock > self.l.dry_seconds / 2.0 && self.transit(None)? {
                (*rescanned, *empty_moves) = (false, 0);
            }
            return Ok(Flow::Continue);
        };
        (*rescanned, *empty_moves) = (false, 0);
        let entry = self.new_entry(&target);
        self.current = json!({"resource": target.resource, "distance": target.distance});
        self.decide("picked", vec![("resource", target.resource.clone()), ("distance", json!(round_int(target.distance()))),
                                   ("approach", json!(target.distance() > self.l.fire_from))]);
        if target.distance() > self.l.fire_from {
            self.publish("approaching", vec![("distance", target.distance.clone())]);
            let outcome = self.approach(&target, None)?;
            self.entries[entry].insert("approach".into(), json!(outcome));
            self.stop_ship()?;
            let rest = selected(self.latest().as_deref());
            let settled = rest.map_or(Value::Null, |r| r.distance);
            self.entries[entry].insert("settled_m".into(), settled.clone());
            self.decide("settled", vec![("distance", settled), ("aim", json!(round_int(self.l.stop_at)))]);
            if outcome != "in_range" {
                self.weapons(false)?;
                self.tried.push(target.identity.clone());
                *self.skipped.entry(outcome.clone()).or_insert(0) += 1;
                self.decide("skipped", vec![("step", json!("approaching")), ("outcome", json!(outcome)),
                                            ("resource", target.resource.clone())]);
                self.current = Value::Null;
                return Ok(Flow::Continue);
            }
            self.decide("in_range", vec![("resource", target.resource.clone())]);
        }
        if !self.laser_slots.is_empty() {
            if !hull_ok_now(self.latest().as_deref()) && !self.mend()? {
                return Ok(Flow::Break);
            }
            self.volley(&target, entry)?;
            self.current = Value::Null;
            return Ok(Flow::Continue);
        }
        let outcome = self.mine(&target)?;
        self.entries[entry].insert("outcome".into(), json!(outcome));
        self.weapons(false)?;
        if outcome == "mined" {
            let at = self.time_at(1);
            self.entries[entry].insert("mined_at".into(), at);
            *self.mined.entry(resource_key(&target.resource)).or_insert(0) += 1;
            self.last_rock = self.monotonic();
            self.read_yield(&target.resource, entry, None, Vec::new())?;
        } else {
            self.tried.push(target.identity.clone());
            *self.skipped.entry(outcome.clone()).or_insert(0) += 1;
            self.decide("skipped", vec![("step", json!("mining")), ("outcome", json!(outcome)), ("resource", target.resource.clone())]);
        }
        self.current = Value::Null;
        Ok(Flow::Continue)
    }
}

enum Flow {
    Continue,
    Break,
}

/// A scanned rock's row to click: from scanned_rocks, or a pass's point.
#[derive(Clone)]
struct Row {
    x: f64,
    y: f64,
    resource: Value,
    box_: Value,
}

impl Row {
    fn square(&self, px: f64, py: f64) -> f64 {
        (self.x - px).powi(2) + (self.y - py).powi(2)
    }
}

fn point_f64(value: &Value) -> (f64, f64) {
    let at = |i: usize| value.get(i).and_then(Value::as_f64).unwrap_or(0.0);
    (at(0), at(1))
}

fn xy(heading: &Value) -> (f64, f64) {
    (heading["x"].as_f64().unwrap_or(0.0), heading["y"].as_f64().unwrap_or(0.0))
}

/// `(row.get("distance") or 1e9)`.
fn distance_or_far(row: &Value) -> f64 {
    match row.get("distance") {
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.as_f64().unwrap_or(1e9),
        _ => 1e9,
    }
}

fn nearest(markers: &[Marker]) -> &Marker {
    let mut best = &markers[0];
    for marker in &markers[1..] {
        if marker.distance < best.distance {
            best = marker;
        }
    }
    best
}

/// `max(h for _, h in readings)`: the first largest reading.
fn max_value(readings: &VecDeque<(f64, Value)>) -> Value {
    let mut best: Option<&Value> = None;
    for (_, h) in readings {
        if best.is_none_or(|b| h.as_f64().unwrap_or(0.0) > b.as_f64().unwrap_or(0.0)) {
            best = Some(h);
        }
    }
    best.cloned().unwrap_or(Value::Null)
}

fn slot_state(view: &BTreeMap<u8, SlotState>, slot: u8) -> R<SlotState> {
    view.get(&slot).cloned().ok_or_else(|| Fault::Error(Exception::new("KeyError", slot.to_string())))
}

/// The Counter key a resource counts under.
fn resource_key(resource: &Value) -> String {
    match resource {
        Value::String(name) => name.clone(),
        Value::Null => "null".into(),
        other => crate::pyjson::py_str(other),
    }
}

/// `counter[key] -= 1`, the key dropped at zero.
fn decrement(counter: &mut IndexMap<String, i64>, key: &str) {
    let count = counter.entry(key.to_string()).or_insert(0);
    *count -= 1;
    if *count == 0 {
        counter.shift_remove(key);
    }
}

fn counter(counts: &IndexMap<String, i64>) -> Value {
    Value::Object(counts.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

/// Mine scanned asteroids of `options.resources` until stopped; the run's result with its run id,
/// shutdown and the diagnostics' completeness (`run_mining`). An error only for options refused
/// before anything starts (scope, resources, ranges, the run folder).
pub fn run_mining(output: &Path, mut options: MiningOptions) -> Result<Map<String, Value>, Exception> {
    let resources: Vec<String> = RESOURCES.iter().filter(|r| options.resources.iter().any(|n| n == *r)).map(|r| r.to_string()).collect();
    if options.scope != "native" && options.scope != "synthetic" {
        return Err(Exception::value("scope"));
    }
    if resources.is_empty() {
        return Err(Exception::value("resources"));
    }
    let o = &options;
    if !(0.0 < o.stop_at && o.stop_at < o.fire_on && o.fire_on <= o.fire_from && o.fire_from < o.max_target_distance
        && o.max_target_distance <= o.scan_reach) {
        return Err(Exception::value("ranges"));
    }
    let cancel_path = crate::ship::resolve(&options.cancel_file);
    let world = options.world.clone();
    let rewards = Arc::new(Mutex::new(world.rewards(output)));
    let mut configuration = options.configuration.clone();
    for (key, value) in [("resources", json!(resources)), ("fire_from", float(o.fire_from)), ("fire_on", float(o.fire_on)),
                         ("stop_at", float(o.stop_at)), ("max_target_distance", float(o.max_target_distance)),
                         ("stall_seconds", float(o.stall_seconds)), ("cancel_file", json!(cancel_path.display().to_string()))] {
        configuration.insert(key.into(), value);
    }
    let settings = Settings { frame_capacity: 1, max_frames: Some(1), ..Settings::default() };
    let diagnostic = DiagnosticRun::new(&output.join("mining"), &format!("{}_mining", options.scope), &Value::Object(configuration), settings)
        .map_err(|e| match e.split_once(": ") {
            Some((kind, message)) if !kind.contains(' ') => Exception::new(kind, message),
            _ => Exception::value(e),
        })?;
    let run_id = diagnostic.journal.run_id.clone();
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: format!("mining-{run_id}"), layout_id: options.profile.clone(), width: options.frame_size.0 as i64,
        height: options.frame_size.1 as i64, journal: Some(Arc::new(RunJournal(diagnostic.clone()))), ..BackendOptions::default()
    }).map_err(|e| Exception::value(e.0))?);
    let weapons_state = options.weapons_state.clone().unwrap_or_default();
    let moving_state = options.moving_state.clone().unwrap_or_default();
    weapons_state.store(false, Ordering::SeqCst);
    moving_state.store(false, Ordering::SeqCst);
    let laser_slots = options.laser_slots.clone();
    let gate = Arc::new(Gate {
        galaxy_open: AtomicBool::new(false), retreating: AtomicBool::new(false), g_on: AtomicBool::new(false),
        cleaning: AtomicBool::new(false), lit: Mutex::new(BTreeSet::new()),
        slot_keys: laser_slots.iter().map(u8::to_string).collect(), observe: options.observe.clone(), cancel_path: cancel_path.clone(),
    });
    {
        let gate = gate.clone();
        backend.set_delivery_contract(Arc::new(move |record| gate.allowed(record)), None).map_err(Exception::runtime)?;
    }
    let read_slots = options.read_slots.clone().unwrap_or_else(|| Arc::new(crate::weapon_slots::slot_states));
    let mut result = Map::new();
    for (key, value) in [("state", json!("blocked")), ("reason", json!("not_started")), ("resources_enabled", json!(resources)),
                         ("mined", json!({})), ("yield", json!({})), ("targets", json!([])), ("skipped", json!({})),
                         ("scans", json!(0)), ("moves", json!(0)), ("loop", Value::Null), ("final_stop_observed", json!(true)),
                         ("weapons_left_on", json!(false)), ("unverified", json!(["cargo", "flight_corridor"]))] {
        result.insert(key.into(), value);
    }
    let limits = obj(vec![("resources", json!(resources)), ("survey", json!(o.survey)), ("fire_on", float(o.fire_on)), ("stop_at", float(o.stop_at)),
                          ("max_target_distance", float(o.max_target_distance)), ("roam_distance", float(o.roam_distance)),
                          ("turn_views", json!(o.turn_views)), ("laser_slots", json!(laser_slots)),
                          ("brake_at", o.brake_at.map_or(Value::Null, float))]);
    let l = Limits {
        frame_size: o.frame_size, targets: o.targets, fire_from: o.fire_from, fire_on: o.fire_on, stop_at: o.stop_at,
        max_target_distance: o.max_target_distance, stall_seconds: o.stall_seconds, approach_seconds: o.approach_seconds,
        stop_timeout: o.stop_timeout, turn_seconds: o.turn_seconds, deceleration: o.deceleration, roam_distance: o.roam_distance,
        roam_moves: o.roam_moves, turn_views: o.turn_views, turn_settle: o.turn_settle, lost_seconds: o.lost_seconds,
        yield_delay: o.yield_delay, focus_wait: o.focus_wait, delivery_timeout: o.delivery_timeout, hull_drop: o.hull_drop,
        hull_window: o.hull_window, hull_drain: o.hull_drain, drain_window: o.drain_window, threat_every: o.threat_every,
        player_range: o.player_range, retreat_seconds: o.retreat_seconds, retreat_calm: o.retreat_calm, close_range: o.close_range,
        platform_range: o.platform_range, turn_clicks: o.turn_clicks, rock_seconds: o.rock_seconds, brake_at: o.brake_at,
        scan_while_mining: o.scan_while_mining, scan_every: o.scan_every, galaxy_look: o.galaxy_look, map_settle: o.map_settle,
        max_reaims: o.max_reaims, dry_seconds: o.dry_seconds, mend_seconds: o.mend_seconds, move_on_distance: o.move_on_distance,
        move_ons: o.move_ons, yellow_resumes: o.yellow_resumes, cruise_speed: o.cruise_speed, beacon_jumps: o.beacon_jumps,
        jump_seconds: o.jump_seconds, dialog_seconds: o.dialog_seconds, transit_range: o.transit_range, clear_wait: o.clear_wait,
        scan_reach: o.scan_reach, survey: o.survey, in_place: o.in_place,
    };
    let factory = std::mem::replace(&mut options.dispatcher_factory,
                                    Box::new(|_, _| Err(Exception::runtime("dispatcher_factory_taken"))));
    let pass_runner = std::mem::replace(&mut options.pass_runner, Box::new(|_| Err(Exception::runtime("pass_runner_taken"))));
    let choose: Choose = options.choose.take().unwrap_or_else(|| {
        let mut rng = crate::ammo_restock::Rng::from_time();
        Box::new(move |count| ((rng.random() * count as f64) as usize).min(count.saturating_sub(1)))
    });
    let started = world.monotonic();
    let mut run = Mining {
        l, world, observe: options.observe.clone(), raw_frame: options.frame.clone(), focused: options.focused.clone(), read_slots,
        resources_now: options.resources_now.clone(), on_decision: options.on_decision.clone(), pass_runner, choose, output: output.to_path_buf(), cancel_path: cancel_path.clone(),
        diagnostic: diagnostic.clone(), backend: backend.clone(), dispatcher: None, rewards, gate, weapons_state, moving_state,
        resources: resources.clone(), laser_slots, mined: IndexMap::new(), skipped: IndexMap::new(), yields: IndexMap::new(), result,
        entries: Vec::new(), tried: Vec::new(),
        guard: Guard { on: true, hull: VecDeque::new(), drain: VecDeque::new(), looked: 0., enemies: Vec::new(), seen: None,
                       outpost_destroyed: false, ships: BTreeSet::new() },
        clicks: VecDeque::new(), speeds: VecDeque::new(), kept: HashMap::new(), docked_looked: 0., prefer: None,
        spot: Spot { turning: true, ..Spot::default() }, passed: Vec::new(), decisions: VecDeque::new(), current: Value::Null,
        shown: None, rocks: Vec::new(), bumped: false, no_card: 0, jumps: 0, jumped_with: 0, transits: 0, transited_with: 0,
        next_scan: 0., resumed: 0, last_rock: started, moved_on: (0, 0), limits,
    };

    let mut error: Option<String> = None;
    let outcome = run.start(factory).and_then(|_| run.body());
    match outcome {
        Ok(()) => {}
        Err(Fault::Threat(exc)) => {
            let clicks = Value::Array(run.clicks.iter().cloned().collect());
            let speeds = Value::Array(run.speeds.iter().cloned().collect());
            run.decide("threat", vec![("reason", json!(exc.reason)), ("clicks", clicks), ("speeds", speeds)]);
            run.set_result("recorded", &exc.reason);
            // The jump away needs no flight first.
            if exc.reason != OUTPOST_DESTROYED && let Err(fault) = run.retreat(exc.marker.clone()) {
                error = Some(format!("retreat_failure: {}", fault.described()));
            }
        }
        Err(Fault::Error(exc)) => {
            let described = exc.described();
            error = Some(described.clone());
            run.set_result("blocked", &described);
            event_log::error("auto_mine", "error", &exc, None, json!({"state": run.shown}));
        }
    }
    // finally:
    run.guard.on = false; // cleanup stops the ship and the lasers whatever it sees
    let mut shutdown = Map::new();
    if let Some(dispatcher) = run.dispatcher.clone() {
        let cleanups: [fn(&mut Mining) -> R<()>; 3] = [|run| run.weapons(false), |run| run.lights_out(), |run| run.stop_ship()];
        for cleanup in cleanups {
            if let Err(exc) = cleanup(&mut run) {
                error = error.or_else(|| Some(format!("cleanup_failure: {}", exc.described())));
            }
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
    backend.cancel("mining_finished");
    backend.flush_journal();
    shutdown.insert("input_idle".into(), json!(backend.pending_requests() == 0 && backend.held_keys().is_empty()));
    shutdown.insert("recognition".into(), json!(true)); // passes own and close their own
    shutdown.insert("source".into(), json!(true));
    // rewards.summary(frame): the last look offered to the log, then read by it.
    let summary = if run.raw_frame.is_some() {
        let taken = run.monotonic();
        let image = run.raw_frame.clone().unwrap()().map_err(|e| e.described());
        if let Ok(image) = &image {
            run.rewards().offer(image.as_ref(), taken);
        }
        let mut image = Some(image);
        run.rewards().summary(Some(&mut || image.take().unwrap_or(Ok(None))))
    } else {
        run.rewards().summary(None)
    };
    run.result.insert("rewards".into(), summary);
    run.result.insert("yield".into(), counter(&run.yields));
    let entries = Value::Array(run.entries.iter().cloned().map(Value::Object).collect());
    run.result.insert("targets".into(), entries);
    let weapons_left_on = run.g_on() || run.gate.any_lit();
    for (key, value) in [("mined", counter(&run.mined)), ("skipped", counter(&run.skipped)), ("weapons_left_on", json!(weapons_left_on)),
                         ("final_stop_observed", json!(!run.moving_state.load(Ordering::SeqCst))),
                         ("cancel_requested", json!(run.canceled())), ("stopped_by", json!(stopped_by(&cancel_path)))] {
        run.result.insert(key.into(), value);
    }
    run.current = Value::Null;
    let reason = run.reason();
    run.decide("ended", vec![("reason", json!(reason))]);
    run.publish("ended", vec![("reason", json!(reason))]);
    let result = run.result.clone();
    let plain = Value::Object(result.clone());
    let mut report = diagnostic.close(&shutdown, &plain, error.as_deref(), 2.0).map_err(Exception::runtime)?;
    report["result"] = plain;
    diagnostics::write_json(&diagnostic.directory.join("report.json"), &report).map_err(Exception::runtime)?;
    let mut out = result;
    out.insert("run_id".into(), json!(run_id));
    out.insert("shutdown".into(), Value::Object(shutdown));
    out.insert("complete_diagnostics".into(), report.get("complete_diagnostics").cloned().unwrap_or(Value::Null));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_edge_is_the_far_side_of_the_view() {
        // Python: (1997, 533) (563, 533) (1997, 533) (2995, 799) (781, 370)
        assert_eq!(turn_edge((2560, 1440), None), (1997, 533));
        assert_eq!(turn_edge((2560, 1440), Some(1281.0)), (563, 533));
        assert_eq!(turn_edge((2560, 1440), Some(1280.0)), (1997, 533), "a marker at the centre turns right");
        assert_eq!(turn_edge((3840, 2160), Some(10.0)), (2995, 799));
        assert_eq!(turn_edge((1001, 999), None), (781, 370));
    }

    #[test]
    fn gap_matches_python() {
        // Python: 2000.0 2731.612737369607 0.0 1036.5464166705335
        assert_eq!(gap((2560, 1440), (1280.0, 720.0), 1000.0, (1280.0, 720.0, 3000.0), 60.0), 2000.0);
        assert_eq!(gap((2560, 1440), (100.0, 720.0), 1000.0, (2400.0, 300.0, 3183.0), 60.0), 2731.612737369607);
        assert_eq!(gap((2560, 1440), (1280.0, 720.0), 3000.0, (1280.0, 720.0, 3000.0), 60.0), 0.0);
        assert_eq!(gap((3840, 2160), (0.0, 0.0), 500.0, (3840.0, 2160.0, 800.5), 90.0), 1036.5464166705335);
    }
}
