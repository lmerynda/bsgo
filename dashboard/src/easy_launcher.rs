//! One-command Manual dashboard startup; discovering a window never sends input
//! (`easy_launcher.py`).
//!
//! Deviations, forced by static types:
//! - A discovered window is a `Candidate`: a readable window or one that could not be inspected
//!   (Python: a `WindowGeometry` or a `{"hwnd", "title", "reason"}` dict).
//! - The collaborators Python injected as callables are `LauncherOptions`; `binding` returns a
//!   `manual_assist_session::Binding`; a session's routines come as a factory (see that module).
//! - `main` is `run` over a `Launch` (the side panel, the browser and a stop signal), so a test
//!   drives the whole start without the desktop; Ctrl+C (Python's KeyboardInterrupt) sets the stop.
//! - The workspace lease locks the whole `workspace.lock` file (Python: its first byte).

use crate::day_stats;
use crate::event_log;
use crate::exception::Exception;
use crate::game_observation::{GameObservationFeed, game_state_view};
use crate::live_frame::{LiveImageError, SampleSource, SourceError};
use crate::manual_assist::{ManualAssistController, RunEnd, truthy};
use crate::manual_assist_session::{Binding, Marker, MarkerReader, OnReady, SelectionEvidenceRecognizer, SessionArgs,
                                   SessionSample, live_image, routines, run_manual_assist_session};
use crate::native_capture::WindowGeometry;
use crate::observer_ui::{ActionAdapter, Adapters, ImageFailure, ObservationAdapter, Py, StartupAdapter, TailnetAccess,
                         UnattachedManualActions, make_server, resolve};
use crate::pyjson;
use crate::recognition::RecognitionResult;
use crate::side_panel::SidePanel;
use crate::startup_layout::{CALIBRATED_SIZE, PROFILE, StartupLayout};
use crate::sync::Event;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const PROTOCOL: &str = "bsgo-manual-assist-launcher-v1";
pub const SERVICE_KIND: &str = "manual_assist_launcher";
pub const GAME_TITLE: &str = "Battlestar Galactica Online";
pub const FLIGHT_DESCRIPTION: &str = "upper-center flight view; inspect for overlays";

fn sleep(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds));
}

// ---------------------------------------------------------------- the game window

/// One window titled like the game.
#[derive(Debug, Clone, PartialEq)]
pub enum Candidate {
    Window(WindowGeometry),
    /// A window that could not be inspected (minimized, gone, ...).
    Unavailable { hwnd: isize, title: String, reason: String },
}

impl Candidate {
    pub fn plain(&self) -> Value {
        match self {
            Candidate::Window(geometry) => geometry.to_value(),
            Candidate::Unavailable { hwnd, title, reason } => json!({"hwnd": hwnd, "title": title, "reason": reason}),
        }
    }

    pub fn hwnd(&self) -> isize {
        match self {
            Candidate::Window(geometry) => geometry.hwnd,
            Candidate::Unavailable { hwnd, .. } => *hwnd,
        }
    }
}

/// The game windows a discovery saw, as a comparable list of their handles.
fn windows(candidates: &[Candidate]) -> Vec<isize> {
    let mut handles: Vec<isize> = candidates.iter().map(Candidate::hwnd).collect();
    handles.sort();
    handles
}

/// Read-only exact-title enumeration, including unsupported-size candidates.
#[cfg(windows)]
pub fn discover_game_windows() -> Result<Vec<Candidate>, Exception> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, IsWindowVisible};
    use windows::core::BOOL;
    unsafe extern "system" fn visit(window: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` is the Vec handed to EnumWindows below, alive for the whole call.
        let found = unsafe { &mut *(param.0 as *mut Vec<isize>) };
        // SAFETY: plain user32 queries on the enumerated window.
        unsafe {
            if !IsWindowVisible(window).as_bool() {
                return BOOL(1);
            }
            let length = GetWindowTextLengthW(window);
            if !(1..=512).contains(&length) {
                return BOOL(1);
            }
        }
        found.push(window.0 as isize);
        BOOL(1)
    }
    let mut visible: Vec<isize> = Vec::new();
    // SAFETY: the callback only reads windows and appends to `visible`.
    unsafe { EnumWindows(Some(visit), LPARAM(&mut visible as *mut Vec<isize> as isize)) }
        .map_err(|_| Exception::runtime("game_window_enumeration_failed"))?;
    let api = crate::native_capture::Win32;
    Ok(visible.into_iter()
        .filter(|&hwnd| crate::native_capture::window_title_of(hwnd) == GAME_TITLE)
        .map(|hwnd| match api.dpi_context(|| api.inspect_window(hwnd, None)) {
            Ok(geometry) => Candidate::Window(geometry),
            Err(error) => Candidate::Unavailable { hwnd, title: GAME_TITLE.into(), reason: error.0 },
        })
        .collect())
}

#[cfg(windows)]
mod placement {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsZoomed, SET_WINDOW_POS_FLAGS,
                                                  SetWindowPos};

    pub struct Geometry {
        pub outer: RECT,
        pub inner: RECT,
        pub origin: Option<POINT>,
        pub monitor: Option<(RECT, RECT)>,
    }

    pub fn iconic(window: HWND) -> bool {
        // SAFETY: plain user32 query.
        unsafe { IsIconic(window).as_bool() }
    }

    pub fn zoomed(window: HWND) -> bool {
        // SAFETY: plain user32 query.
        unsafe { IsZoomed(window).as_bool() }
    }

    pub fn rects(window: HWND) -> Option<(RECT, RECT)> {
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        // SAFETY: user32 fills the two rectangles.
        unsafe { (GetWindowRect(window, &mut outer).is_ok() && GetClientRect(window, &mut inner).is_ok()).then_some((outer, inner)) }
    }

    pub fn origin(window: HWND) -> Option<POINT> {
        let mut origin = POINT::default();
        // SAFETY: user32 fills the point.
        unsafe { ClientToScreen(window, &mut origin).as_bool().then_some(origin) }
    }

    /// (monitor, work area) of the monitor nearest the window.
    pub fn monitor(window: HWND) -> Option<(RECT, RECT)> {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: user32 fills the sized MONITORINFO.
        unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() }
            .then_some((info.rcMonitor, info.rcWork))
    }

    pub fn move_window(window: HWND, left: i32, top: i32, width: i32, height: i32, flags: u32) -> bool {
        // SAFETY: a window-manager move/resize of the given top-level window; no activation.
        unsafe { SetWindowPos(window, None, left, top, width, height, SET_WINDOW_POS_FLAGS(flags)).is_ok() }
    }

    pub fn read(window: HWND) -> Option<Geometry> {
        let (outer, inner) = rects(window)?;
        Some(Geometry { outer, inner, origin: origin(window), monitor: monitor(window) })
    }
}

/// Move a window whose client area runs past its monitor so the client sits at the monitor's
/// top-left, the frame off-screen. Returns whether it moved.
///
/// A 2560x1440 game windowed on a 2560x1440 screen opens with its client at (0,12): every capture
/// then fails "outside the virtual desktop" (live 2026-12-05, a ship change waited on it). A
/// window-manager move only: no resize, focus change or game input.
#[cfg(windows)]
pub fn place_game_client(hwnd: isize) -> bool {
    let window = crate::native_capture::hwnd_handle(hwnd);
    let api = crate::native_capture::Win32;
    api.dpi_context(|| {
        if placement::iconic(window) || placement::zoomed(window) {
            return Ok(false);
        }
        let Some(placement::Geometry { outer, inner, origin: Some(origin), monitor: Some((screen, _)) }) = placement::read(window)
        else { return Ok(false) };
        let (width, height) = (inner.right, inner.bottom);
        if screen.left <= origin.x && screen.top <= origin.y && origin.x + width <= screen.right && origin.y + height <= screen.bottom {
            return Ok(false);
        }
        if width > screen.right - screen.left || height > screen.bottom - screen.top {
            return Ok(false);
        }
        // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER
        Ok(placement::move_window(window, screen.left - (origin.x - outer.left), screen.top - (origin.y - outer.top), 0, 0,
                                  0x0001 | 0x0004 | 0x0010 | 0x0200))
    }).unwrap_or(false)
}

/// Resize the window so its physical client area is `client_size`.
///
/// A window-manager resize only: no focus change, activation or game input. The window moves
/// to its monitor's top-left work corner, leaving the right edge free for the Wingman panel;
/// when the framed window is larger than the work area, the client fills the monitor from its
/// top-left, the frame off-screen.
#[cfg(windows)]
pub fn fit_game_client(hwnd: isize, client_size: (u32, u32)) -> Result<(u32, u32), Exception> {
    let window = crate::native_capture::hwnd_handle(hwnd);
    let (width, height) = (client_size.0 as i32, client_size.1 as i32);
    let api = crate::native_capture::Win32;
    let fitted = api.dpi_context(|| {
        let refuse = |reason: &str| Ok(Err(Exception::value(reason)));
        if placement::iconic(window) {
            return refuse("game_window_minimized");
        }
        if placement::zoomed(window) {
            return refuse("game_window_maximized");
        }
        let Some((outer, inner)) = placement::rects(window) else { return refuse("game_window_geometry_unreadable") };
        let frame = ((outer.right - outer.left) - inner.right, (outer.bottom - outer.top) - inner.bottom);
        let total = (width + frame.0, height + frame.1);
        let Some((screen, work)) = placement::monitor(window) else { return refuse("game_monitor_unreadable") };
        let (left, top) = if total.0 <= work.right - work.left && total.1 <= work.bottom - work.top {
            (work.left, work.top)
        } else if width <= screen.right - screen.left && height <= screen.bottom - screen.top {
            // A 2560x1440 client on a 2560x1440 monitor (live 2026-12-08, the game windowed at
            // 2329x1231 and Auto-mine unavailable): the client fills the monitor, the frame off-screen,
            // as place_game_client puts it.
            let Some(origin) = placement::origin(window) else { return refuse("game_window_geometry_unreadable") };
            (screen.left - (origin.x - outer.left), screen.top - (origin.y - outer.top))
        } else {
            return refuse("game_monitor_too_small_for_validated_size");
        };
        // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER
        if !placement::move_window(window, left, top, total.0, total.1, 0x0004 | 0x0010 | 0x0200) {
            return refuse("game_window_resize_refused");
        }
        let Some((_, inner)) = placement::rects(window) else { return refuse("game_window_geometry_unreadable") };
        Ok(Ok((inner.right as u32, inner.bottom as u32)))
    }).map_err(|e| Exception::new("NativeCaptureError", e.0))?;
    fitted
}

/// The selected asteroid's marker on this frame, when the HUD verified the selection on it.
pub fn marker_reader(sample: &SessionSample, result: &RecognitionResult) -> Marker {
    let unknown = |reason: &str| Marker::Unclassified("unknown".into(), reason.into());
    let selected = result.fields.get("asteroid_selected");
    if !selected.is_some_and(|s| s.valid && s.value == json!(true) && s.observed_at == sample.acquired_at) {
        return unknown("selected_marker_not_verified");
    }
    let image = sample.to_image();
    if image.dimensions() != result.frame_size {
        return unknown("selected_marker_image_geometry_mismatch");
    }
    let scale = crate::visible_scan_probe::hud_scale(result);
    match crate::selected_scan_vision::read_selected_marker(&image, true, scale) {
        (Some(_), Some(classified), _) => Marker::Classified(classified),
        (_, _, reason) => unknown(reason),
    }
}

// ---------------------------------------------------------------- EasyLauncher

pub type Discover = Arc<dyn Fn() -> Result<Vec<Candidate>, Exception> + Send + Sync>;
/// `binding(hwnd, pid, profile, allow_focus_handover)`.
pub type BindingFactory = Arc<dyn Fn(isize, u32, &str, bool) -> Result<Binding, Exception> + Send + Sync>;
pub type SessionRunner = Arc<dyn Fn(&Path, SessionArgs) -> Result<Value, Exception> + Send + Sync>;
pub type FitWindow = Arc<dyn Fn(isize, (u32, u32)) -> Result<(u32, u32), Exception> + Send + Sync>;
pub type PlaceWindow = Arc<dyn Fn(isize) -> bool + Send + Sync>;

/// `EasyLauncher(...)`'s keyword arguments.
pub struct LauncherOptions {
    pub discover: Discover,
    pub binding: BindingFactory,
    pub session_runner: SessionRunner,
    pub synthetic: bool,
    pub fit_window: FitWindow,
    pub place_window: PlaceWindow,
}

#[cfg(windows)]
impl Default for LauncherOptions {
    fn default() -> Self {
        LauncherOptions {
            discover: Arc::new(discover_game_windows),
            binding: Arc::new(|hwnd, pid, profile, allow| crate::manual_assist_session::native_binding(hwnd, pid, profile, allow)),
            session_runner: Arc::new(run_manual_assist_session),
            synthetic: false,
            fit_window: Arc::new(fit_game_client),
            place_window: Arc::new(place_game_client),
        }
    }
}

struct State {
    phase: String,
    reason: String,
    candidates: Vec<Value>,
    game: Option<Map<String, Value>>,
    controller: Option<Arc<ManualAssistController>>,
    observation_feed: Option<Arc<GameObservationFeed>>,
    mining_enabled: bool,
    thread: Option<JoinHandle<()>>,
    cancel: Option<PathBuf>,
    closed: bool,
    last_report: Option<Value>,
    cleanup_unresolved: bool,
    /// The game windows the last connection attempt saw.
    tried_windows: Option<Vec<isize>>,
}

impl State {
    fn session_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

/// Persistent UI supervisor with at most one drained, pinned game session.
pub struct EasyLauncher {
    pub workspace: PathBuf,
    pub runs_root: PathBuf,
    pub synthetic: bool,
    pub instance_id: String,
    discover: Discover,
    binding: BindingFactory,
    session_runner: SessionRunner,
    fit_window: FitWindow,
    place_window: PlaceWindow,
    state: Mutex<State>,
    me: Weak<EasyLauncher>,
}

fn owner_of(controller: &ManualAssistController) -> Value {
    ManualAssistController::actions_snapshot(&controller)["ownership"]["owner"].clone()
}

impl EasyLauncher {
    pub fn new(workspace: &Path, runs_root: &Path, options: LauncherOptions) -> std::io::Result<Arc<EasyLauncher>> {
        let (workspace, runs_root) = (resolve(workspace), resolve(runs_root));
        std::fs::create_dir_all(&runs_root)?;
        Ok(Arc::new_cyclic(|me| EasyLauncher {
            workspace, runs_root, synthetic: options.synthetic, instance_id: uuid::Uuid::new_v4().simple().to_string(),
            discover: options.discover, binding: options.binding, session_runner: options.session_runner,
            fit_window: options.fit_window, place_window: options.place_window,
            state: Mutex::new(State {
                phase: "waiting_for_game".into(), reason: "Open the game, then choose Retry connection.".into(),
                candidates: Vec::new(), game: None, controller: None, observation_feed: None, mining_enabled: true,
                thread: None, cancel: None, closed: false, last_report: None, cleanup_unresolved: false, tried_windows: None,
            }),
            me: me.clone(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn current_controller(&self) -> Option<Arc<ManualAssistController>> {
        self.lock().controller.clone()
    }

    /// Whether a connection attempt or its session still runs (Python's `_thread.is_alive()`).
    pub fn session_thread_alive(&self) -> bool {
        self.lock().session_running()
    }

    /// The last session's report.
    pub fn last_report(&self) -> Option<Value> {
        self.lock().last_report.clone()
    }

    pub fn mining_enabled(&self) -> bool {
        self.lock().mining_enabled
    }

    pub fn game_state_snapshot(&self) -> Value {
        let feed = self.lock().observation_feed.clone();
        let state = match feed {
            Some(feed) => feed.game_state_snapshot(),
            None => game_state_view(None, crate::clock::monotonic()),
        };
        let mut state = match state {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        state.insert("features".into(), self.features_snapshot());
        Value::Object(state)
    }

    pub fn stats_directory(&self) -> PathBuf {
        self.workspace.join("logs").join("npc-stats")
    }

    pub fn today_snapshot(&self) -> Value {
        day_stats::today(&self.runs_root, &self.stats_directory(), None)
    }

    pub fn features_snapshot(&self) -> Value {
        json!({"mining": {"enabled": self.mining_enabled(), "switchable": true},
               "game_observation": {"enabled": true, "switchable": false}})
    }

    pub fn set_feature(&self, name: &str, enabled: &Value) -> Value {
        let Some(enabled) = enabled.as_bool().filter(|_| name == "mining") else {
            return json!({"accepted": false, "reason": "invalid_feature_setting", "state": self.features_snapshot()});
        };
        if let Some(controller) = self.current_controller() {
            if !owner_of(&controller).is_null() {
                return json!({"accepted": false, "reason": "stop_active_routine_before_feature_change",
                              "state": self.features_snapshot()});
            }
            // Enabling a feature only makes its UI/recognition available; a change ends the scan toggle.
            ManualAssistController::stop_everything(&controller, "feature switch");
        }
        self.lock().mining_enabled = enabled;
        event_log::emit("launcher", "feature_set", None, json!({"feature": name, "enabled": enabled}));
        json!({"accepted": true, "reason": if enabled { "feature_enabled" } else { "feature_disabled" },
               "state": self.features_snapshot()})
    }

    pub fn live_frame_snapshot(&self) -> Value {
        let (phase, reason, feed, game) = {
            let state = self.lock();
            (state.phase.clone(), state.reason.clone(), state.observation_feed.clone(), state.game.clone())
        };
        let Some(feed) = feed else {
            return json!({"available": false, "identity": null, "version": null, "image_url": null,
                "status": "waiting", "fresh": false, "connected": false, "reason": reason,
                "acquired_at": null, "age_seconds": null, "frame_size": null});
        };
        let mut state = match feed.frames.snapshot() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let connected = phase == "connected" && truthy(state.get("connected"));
        let fresh = connected && truthy(state.get("fresh"));
        let available = truthy(state.get("available"));
        let own_reason = state.get("reason").cloned().unwrap_or(Value::Null);
        state.insert("connected".into(), json!(connected));
        state.insert("fresh".into(), json!(fresh));
        state.insert("status".into(), json!(if fresh { "current" } else if available { "last_known" } else { "waiting" }));
        state.insert("reason".into(), if connected { own_reason } else { json!(reason) });
        state.insert("connection_id".into(), game.and_then(|g| g.get("connection_id").cloned()).unwrap_or(Value::Null));
        state.insert("launcher_instance_id".into(), json!(self.instance_id));
        Value::Object(state)
    }

    pub fn live_frame_image(&self, identity: &str, version: u64) -> Result<(Vec<u8>, String), ImageFailure> {
        match self.lock().observation_feed.clone() {
            Some(feed) => live_image(&feed, identity, version),
            None => Err(ImageFailure::Live(LiveImageError { code: 404, reason: "live_image_unavailable".into() })),
        }
    }

    pub fn startup_snapshot(&self) -> Value {
        let (phase, reason, game, candidates, closed, cleanup_unresolved, session_running, feed, controller) = {
            let state = self.lock();
            (state.phase.clone(), state.reason.clone(), state.game.clone(), state.candidates.clone(), state.closed,
             state.cleanup_unresolved, state.session_running(), state.observation_feed.clone(), state.controller.clone())
        };
        let observation = match (&feed, &controller) {
            (Some(feed), _) => Some(feed.snapshot()),
            (None, Some(controller)) => Some(ManualAssistController::actions_snapshot(&controller)["current_observation"].clone()),
            (None, None) => None,
        }.filter(|o| !o.is_null());
        let game = game.map(|game| {
            let mut game = game;
            if let Some(calibration) = observation.as_ref().and_then(|o| o.get("layout_calibration")).filter(|c| truthy(Some(c))) {
                let mut calibration = calibration.as_object().cloned().unwrap_or_default();
                let age = observation.as_ref().and_then(|o| o["age_seconds"].as_f64());
                if phase != "connected" || !age.is_some_and(|a| (0. ..2.).contains(&a)) {
                    calibration.insert("status".into(), json!("pending"));
                    calibration.insert("reason".into(), json!("fresh_calibration_capture_required"));
                }
                let mut layout = game.get("startup_layout").and_then(Value::as_object).cloned().unwrap_or_default();
                layout.insert("calibration".into(), Value::Object(calibration));
                game.insert("startup_layout".into(), Value::Object(layout));
            }
            let fresh_healthy = observation.as_ref().is_some_and(|o| truthy(o.get("healthy"))
                && o["age_seconds"].as_f64().is_some_and(|a| (0. ..2.).contains(&a)));
            game.insert("window_attached".into(), json!(phase == "connected"));
            game.insert("observation_healthy".into(), if observation.is_some() { json!(fresh_healthy) } else { Value::Null });
            game.insert("observation_age_seconds".into(),
                        observation.as_ref().and_then(|o| o.get("age_seconds").cloned()).unwrap_or(Value::Null));
            game.insert("observation_reason".into(),
                        if fresh_healthy { Value::Null } else { json!("fresh_healthy_image_not_available") });
            Value::Object(game)
        });
        json!({"protocol": PROTOCOL, "service_kind": SERVICE_KIND, "instance_id": self.instance_id,
               "workspace": self.workspace.display().to_string(), "runs_root": self.runs_root.display().to_string(),
               "synthetic": self.synthetic, "phase": phase, "reason": reason, "game": game.unwrap_or(Value::Null),
               "candidates": candidates, "retry_available": !closed && !session_running && !cleanup_unresolved,
               "cleanup_unresolved": cleanup_unresolved, "features": self.features_snapshot(),
               "focus_handover": match &controller {
                   Some(controller) => ManualAssistController::focus_handover_snapshot(&controller),
                   None => json!({"enabled": false, "available": false, "reason": "game_connection_not_attached"}),
               }})
    }

    pub fn actions_snapshot(&self) -> Value {
        let controller = self.current_controller();
        let mut state = match &controller {
            Some(controller) => ManualAssistController::actions_snapshot(&controller),
            None => UnattachedManualActions::snapshot(),
        };
        let layout = self.lock().game.as_ref().and_then(|g| g.get("startup_layout").cloned());
        if let Some(layout) = layout.filter(|l| l["control_supported"] != json!(true)) {
            // Only the routines that read the scaled HUD stay available here.
            let allowed: Vec<Value> = layout["scaled_routines"].as_array().cloned().unwrap_or_default();
            // Once the HUD scale is measured, the selected-target token arms the
            // scans allowed here; start_action still refuses Approach at this size.
            let keep = ["scan_selected", "auto_scan_selected"].iter().any(|n| allowed.contains(&json!(n)))
                && controller.as_ref().is_some_and(|c| c.scaled_hud());
            if !keep {
                state["assessment_context"] = Value::Null;
            }
            if let Some(Value::Object(routines)) = state.get_mut("routines") {
                for (name, item) in routines.iter_mut() {
                    if !allowed.contains(&json!(name)) && let Value::Object(item) = item {
                        item.insert("ready".into(), json!(false));
                        item.insert("start_allowed".into(), json!(false));
                        item.insert("reason".into(), layout["control_reason"].clone());
                    }
                }
            }
        }
        if !self.mining_enabled() {
            state["assessment_context"] = Value::Null;
            state["visible_assessment_context"] = Value::Null;
            if let Some(Value::Object(routines)) = state.get_mut("routines") {
                for item in routines.values_mut() {
                    if let Value::Object(item) = item {
                        item.insert("available".into(), json!(false));
                        item.insert("ready".into(), json!(false));
                        item.insert("start_allowed".into(), json!(false));
                        item.insert("reason".into(), json!("mining_feature_disabled"));
                    }
                }
            }
        }
        state
    }

    pub fn start_action(&self, name: &str, request: Option<&Value>) -> Result<Value, Exception> {
        if !self.mining_enabled() {
            return Ok(json!({"accepted": false, "reason": "mining_feature_disabled", "state": self.actions_snapshot()}));
        }
        let layout = self.lock().game.as_ref().and_then(|g| g.get("startup_layout").cloned());
        if let Some(layout) = layout
            && layout["control_supported"] != json!(true)
            && !layout["scaled_routines"].as_array().is_some_and(|a| a.contains(&json!(name))) {
            return Ok(json!({"accepted": false, "reason": layout["control_reason"], "state": self.actions_snapshot()}));
        }
        match self.current_controller() {
            Some(controller) => ManualAssistController::start_action(&controller, name, request),
            None => Ok(json!({"accepted": false, "reason": "game_connection_not_attached", "state": self.actions_snapshot()})),
        }
    }

    pub fn stop_action(&self, name: &str, source: Option<&str>) -> Value {
        match self.current_controller() {
            Some(controller) => ManualAssistController::stop_action(&controller, name, true, source, None),
            None => json!({"accepted": false, "reason": "game_connection_not_attached", "state": self.actions_snapshot()}),
        }
    }

    pub fn close_map(&self) -> Result<Value, Exception> {
        match self.current_controller() {
            Some(controller) => ManualAssistController::close_map(&controller),
            None => Ok(json!({"accepted": false, "reason": "game_connection_not_attached"})),
        }
    }

    pub fn stop_movement(&self) -> Result<Value, Exception> {
        match self.current_controller() {
            Some(controller) => ManualAssistController::stop_movement(&controller),
            None => Ok(json!({"accepted": false, "reason": "game_connection_not_attached"})),
        }
    }

    pub fn stop_everything(&self, source: &str) -> Value {
        match self.current_controller() {
            Some(controller) => ManualAssistController::stop_everything(&controller, source),
            None => json!({"accepted": true, "reason": "already_idle", "state": self.actions_snapshot()}),
        }
    }

    pub fn set_focus_handover(&self, enabled: &Value) -> Value {
        let outcome = match self.current_controller() {
            Some(controller) => ManualAssistController::set_focus_handover(&controller, enabled),
            None => json!({"accepted": false, "reason": "game_connection_not_attached"}),
        };
        let mut outcome = outcome.as_object().cloned().unwrap_or_default();
        outcome.insert("state".into(), self.startup_snapshot());
        Value::Object(outcome)
    }

    pub fn retry_connection(&self) -> Value {
        let reason = {
            let mut state = self.lock();
            let mut reason = state.closed.then_some("launcher_closed");
            if state.session_running() {
                reason = reason.or(Some("connection_or_session_already_active"));
            }
            if state.cleanup_unresolved {
                reason = reason.or(Some("previous_session_shutdown_unresolved"));
            }
            if state.controller.as_ref().is_some_and(|c| !owner_of(c).is_null()) {
                reason = reason.or(Some("previous_action_cleanup_unresolved"));
            }
            if reason.is_none() {
                state.phase = "connecting".into();
                state.reason = "Discovering the unique supported game window; no focus or input.".into();
                let me = self.me.upgrade().expect("the launcher is alive while called");
                state.thread = Some(std::thread::Builder::new().name("manual-dashboard-session".into())
                    .spawn(move || me.connect()).expect("a thread can be started"));
            }
            reason
        };
        event_log::emit("launcher", "connect_requested", None, json!({"accepted": reason.is_none(), "reason": reason}));
        json!({"accepted": reason.is_none(), "reason": reason.unwrap_or("connection_retry_started"),
               "state": self.startup_snapshot()})
    }

    /// One look for a game to attach to: when no session runs and the game windows differ from
    /// those the last attempt saw, retry the connection. Live 2026-11-30 the game was closed at 01:44
    /// and reopened; the dashboard stayed on the dead session until restarted, and a travel start from
    /// the phone was refused as game_window_not_foreground. Starts are one click: no Retry first.
    pub fn reattach(&self) -> Result<bool, Exception> {
        let tried = {
            let state = self.lock();
            if state.closed || state.cleanup_unresolved || state.session_running() || state.phase == "connected" {
                return Ok(false);
            }
            state.tried_windows.clone()
        };
        let seen = windows(&(self.discover)()?);
        if seen.is_empty() || Some(&seen) == tried.as_ref() {
            return Ok(false);
        }
        event_log::emit("launcher", "game_window_appeared", None, json!({"windows": seen}));
        Ok(self.retry_connection()["accepted"] == json!(true))
    }

    /// `reattach` every `interval` seconds until the launcher closes.
    pub fn watch_game(&self, interval: f64) {
        while !self.lock().closed {
            if let Err(exc) = self.reattach() {
                event_log::error("launcher", "reattach_failed", &exc, None, Value::Null);
            }
            sleep(interval);
        }
    }

    /// Resize the game client to the validated size, then reconnect.
    pub fn fit_game_window(&self) -> Value {
        let refuse = |reason: &str| json!({"accepted": false, "reason": reason, "state": self.startup_snapshot()});
        let (mut reason, controller, cancel, running) = {
            let state = self.lock();
            let mut reason = state.closed.then_some("launcher_closed".to_string());
            if state.cleanup_unresolved {
                reason = reason.or(Some("previous_session_shutdown_unresolved".into()));
            }
            (reason, state.controller.clone(), state.cancel.clone(), state.session_running())
        };
        if controller.as_ref().is_some_and(|c| !owner_of(c).is_null()) {
            reason = reason.or(Some("input_owner_busy".into()));
        }
        if let Some(reason) = reason {
            return refuse(&reason);
        }
        let candidates = match (self.discover)() {
            Ok(candidates) => candidates,
            Err(exc) => return refuse(&format!("game_window_discovery_failed: {}", exc.kind)),
        };
        let found: Vec<&WindowGeometry> = candidates.iter().filter_map(|c| match c {
            Candidate::Window(geometry) => Some(geometry),
            Candidate::Unavailable { .. } => None,
        }).collect();
        if candidates.len() != 1 || found.len() != 1 {
            return refuse(if candidates.is_empty() { "game_window_not_found" } else { "game_window_not_unique" });
        }
        let game = found[0];
        if (game.client_size.0 as u32, game.client_size.1 as u32) != CALIBRATED_SIZE {
            match (self.fit_window)(game.hwnd, CALIBRATED_SIZE) {
                Ok(fitted) if fitted == CALIBRATED_SIZE => {}
                Ok(_) => return refuse("game_window_size_not_applied"),
                Err(exc) => return refuse(&if exc.kind == "ValueError" { exc.message }
                                           else { format!("game_window_resize_failed: {}", exc.kind) }),
            }
        } else if self.startup_snapshot()["phase"] == "connected" {
            return json!({"accepted": true, "reason": "game_window_already_validated_size", "state": self.startup_snapshot()});
        }
        // The resize invalidates the pinned capture session; end it and reconnect
        // at the new size off the request thread.
        event_log::emit("launcher", "game_window_fitted", None, json!({"size": [CALIBRATED_SIZE.0, CALIBRATED_SIZE.1]}));
        if running && let Some(cancel) = &cancel {
            let _ = std::fs::write(cancel, "game window fitted to validated size");
        }
        {
            let mut state = self.lock();
            state.phase = "connecting".into();
            state.reason = "Game window fitted; reconnecting at 2560x1440.".into();
        }
        let me = self.me.upgrade().expect("the launcher is alive while called");
        std::thread::Builder::new().name("manual-dashboard-fit".into()).spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while me.session_thread_alive() && Instant::now() < deadline {
                sleep(0.01);
            }
            me.retry_connection();
        }).expect("a thread can be started");
        json!({"accepted": true, "reason": "game_window_fitted", "state": self.startup_snapshot()})
    }

    fn connect(self: Arc<Self>) {
        let mut session_entered = false;
        if let Err(exc) = self.clone().attach(&mut session_entered) {
            {
                let mut state = self.lock();
                if session_entered {
                    state.cleanup_unresolved = true;
                }
                state.phase = "blocked".into();
                state.reason = exc.message.clone();
            }
            event_log::error("launcher", "connect_failed", &exc, None, json!({"session_entered": session_entered}));
        }
    }

    fn attach(self: Arc<Self>, session_entered: &mut bool) -> Result<(), Exception> {
        let mut candidates = (self.discover)()?;
        // A client area off the screen cannot be captured: move it on and look again.
        if let [Candidate::Window(only)] = candidates.as_slice()
            && (self.place_window)(only.hwnd) {
            event_log::emit("launcher", "game_window_placed", None,
                            json!({"hwnd": only.hwnd, "screen_origin": [only.screen_origin.0, only.screen_origin.1]}));
            candidates = (self.discover)()?;
        }
        {
            let mut state = self.lock();
            state.candidates = candidates.iter().map(Candidate::plain).collect();
            state.tried_windows = Some(windows(&candidates));
        }
        let candidate = match candidates.as_slice() {
            [] => return Err(Exception::value("No visible game window found. Open or restore the game, then Retry connection.")),
            [Candidate::Window(geometry)] => geometry.clone(),
            [Candidate::Unavailable { reason, .. }] => return Err(Exception::value(format!(
                "Game window is unavailable: {reason}. Restore it, then Retry connection."))),
            _ => return Err(Exception::value("Multiple game windows found. Keep one game window open, then Retry connection.")),
        };
        if candidate.title != GAME_TITLE {
            return Err(Exception::value("Unexpected game window title. Retry connection."));
        }
        let size = (candidate.client_size.0 as u32, candidate.client_size.1 as u32);
        let layout = StartupLayout::new(size).map_err(Exception::value)?;
        let binding = (self.binding)(candidate.hwnd, candidate.pid, PROFILE, true)?;
        if binding.geometry != candidate {
            return Err(Exception::value("Game window changed during connection. Retry connection."));
        }
        let geometry = binding.geometry.clone();
        let connection_id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!("manual-dashboard-{}{}", chrono::Utc::now().format("%Y%m%d-%H%M%S-"), &connection_id[..8]);
        let output = self.runs_root.join(&name);
        let cancel = self.runs_root.join(format!("{name}-stop.request"));
        let wheel_point = json!([size.0 / 2, size.1 / 3]);
        let mut configuration = json!({"profile": PROFILE, "hwnd": geometry.hwnd, "expected_pid": geometry.pid,
            "client_size": [geometry.client_size.0, geometry.client_size.1],
            "screen_origin": [geometry.screen_origin.0, geometry.screen_origin.1],
            "connection_id": connection_id, "launcher_instance_id": self.instance_id,
            "capture_mode": "window_graphics_capture", "foreground_required_for_observation": false,
            "foreground_required_for_input": true, "minimum_key_hold_seconds": 0.05,
            "wheel_point": wheel_point, "flight_point_assessed": false,
            "flight_point_description": FLIGHT_DESCRIPTION, "focus_handover_enabled": false});
        configuration["startup_layout"] = Value::Object(layout.metadata());
        let mining = Arc::downgrade(&self);
        let general_reader = (binding.recognizer)(Some(Box::new(move || mining.upgrade().is_some_and(|l| l.mining_enabled()))))?;
        let reader = SelectionEvidenceRecognizer::new(general_reader, Some(Arc::new(marker_reader) as MarkerReader));
        let runner = {
            let (binding, configuration, wheel_point) = (binding.clone(), configuration.clone(), wheel_point.clone());
            let scope = if self.synthetic { "synthetic" } else { "native" };
            let stats_db = (!self.synthetic).then(crate::stats::db);
            let stats_directory = self.stats_directory();
            Box::new(move |provider| routines(&binding, PROFILE, configuration, wheel_point, false, Some(provider), scope,
                                              stats_db, Some(stats_directory)))
        };
        let connected: OnReady = {
            let me = Arc::downgrade(&self);
            let (geometry, connection_id, output, cancel) = (geometry.clone(), connection_id.clone(), output.clone(), cancel.clone());
            let metadata = layout.metadata();
            let control_supported = layout.control_supported();
            Arc::new(move |controller: Arc<ManualAssistController>, feed: Option<Arc<GameObservationFeed>>, _port| {
                let Some(me) = me.upgrade() else { return };
                if !me.synthetic {
                    // A run Wingman ends by itself goes to a Claude Code session (escalate.rs).
                    let hand = Arc::new(crate::escalate::Escalation::new(me.runs_root.join("claude-hand-over.json"),
                                                                         None, None, None, None));
                    let hook: RunEnd = Arc::new(move |end: Value| { hand.handle(&end); });
                    controller.set_on_run_end(Some(hook));
                }
                let mut state = me.lock();
                state.controller = Some(controller);
                state.observation_feed = feed;
                let mut game = geometry.to_value().as_object().cloned().unwrap_or_default();
                game.insert("connection_id".into(), json!(connection_id));
                game.insert("output".into(), json!(output.display().to_string()));
                game.insert("cancel_file".into(), json!(cancel.display().to_string()));
                game.insert("profile".into(), json!(PROFILE));
                game.insert("startup_layout".into(), Value::Object(metadata.clone()));
                state.game = Some(game);
                state.phase = "connected".into();
                event_log::emit("launcher", "game_attached", None, json!({"hwnd": geometry.hwnd, "pid": geometry.pid,
                    "client_size": [geometry.client_size.0, geometry.client_size.1], "connection_id": connection_id,
                    "output": output.display().to_string()}));
                state.reason = if control_supported {
                    "Connected to the game.".into()
                } else {
                    format!("Detected {}x{} client. Routines read the HUD at its measured scale; Approach needs 2560x1440.",
                            geometry.client_size.0, geometry.client_size.1)
                };
                if state.closed {
                    let _ = std::fs::write(&cancel, "launcher closed");
                }
            })
        };
        {
            let mut state = self.lock();
            if state.closed {
                return Ok(());
            }
            state.cancel = Some(cancel.clone());
        }
        *session_entered = true;
        let source = Arc::clone(&binding.source);
        let mut args = SessionArgs::new(
            Arc::new(move || source(0.5, false).map(|s| Box::new(s) as Box<dyn SampleSource>)
                .map_err(|e| SourceError { type_name: e.kind, message: e.message })),
            { let reader = Arc::clone(&reader); Box::new(move || Ok(reader.recognizer())) },
            configuration);
        args.selection_track_provider = Some(reader.track_provider());
        args.runner = Some(runner);
        args.cancel_file = Some(cancel);
        args.activation_ready = Some(Arc::clone(&binding.ready));
        args.focus_handover_capability = binding.handover.clone();
        args.wheel_point = Some(wheel_point);
        args.wheel_point_description = json!(FLIGHT_DESCRIPTION);
        args.action_output_root = Some(self.runs_root.clone());
        args.synthetic = self.synthetic;
        args.on_ready = Some(connected);
        let report = (self.session_runner)(&output, args)?;
        let (phase, why, cleanup_unresolved) = {
            let mut state = self.lock();
            let shutdown = report.get("shutdown").and_then(Value::as_object).cloned().unwrap_or_default();
            state.cleanup_unresolved = !shutdown.values().all(|v| *v == json!(true))
                || !["manual_actions", "observer_server", "recognition", "source"].iter().all(|n| shutdown.get(*n) == Some(&json!(true)));
            let error = report.get("error").filter(|e| truthy(Some(e))).cloned();
            state.phase = if error.is_some() || state.cleanup_unresolved { "blocked" } else { "disconnected" }.into();
            state.reason = if state.cleanup_unresolved {
                "Previous session workers did not stop. Retry is blocked until cleanup is resolved.".into()
            } else {
                match &error {
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => pyjson::py_str(other),
                    None => "Observation session ended. Retry connection when the game is ready.".into(),
                }
            };
            state.last_report = Some(report.clone());
            (state.phase.clone(), state.reason.clone(), state.cleanup_unresolved)
        };
        // Until Retry connection the closed controller stays attached: control reads controller_closed.
        event_log::emit("launcher", "game_detached", None, json!({"phase": phase, "reason": why,
            "result": report.get("result").and_then(|r| r.get("reason")).cloned().unwrap_or(Value::Null),
            "error": report.get("error").cloned().unwrap_or(Value::Null), "cleanup_unresolved": cleanup_unresolved}));
        Ok(())
    }

    /// Stop the session and report whether everything stopped cleanly.
    pub fn close(&self, timeout: f64) -> bool {
        event_log::emit("launcher", "launcher_closing", None, Value::Null);
        let cancel = {
            let mut state = self.lock();
            state.closed = true;
            state.cancel.clone()
        };
        if let Some(cancel) = cancel {
            let _ = std::fs::write(cancel, "explicit dashboard shutdown");
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        while self.session_thread_alive() && Instant::now() < deadline {
            sleep(0.01);
        }
        let state = self.lock();
        !state.session_running() && !state.cleanup_unresolved
            && state.controller.as_ref().is_none_or(|c| owner_of(c).is_null())
    }
}

impl ObservationAdapter for EasyLauncher {
    fn game_state_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::game_state_snapshot(self)))
    }
}

impl ActionAdapter for EasyLauncher {
    fn actions_snapshot(&self) -> Py<Value> {
        Ok(EasyLauncher::actions_snapshot(self))
    }
    fn start_action(&self, name: &str, request: Value) -> Py<Value> {
        EasyLauncher::start_action(self, name, Some(&request))
    }
    fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value> {
        Ok(EasyLauncher::stop_action(self, name, source))
    }
    fn has_stop_everything(&self) -> bool {
        true
    }
    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::stop_everything(self, source)))
    }
    fn set_focus_handover(&self, enabled: &Value) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::set_focus_handover(self, enabled)))
    }
    fn live_frame_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::live_frame_snapshot(self)))
    }
    fn live_frame_image(&self, identity: &str, version: u64) -> Option<Result<(Vec<u8>, String), ImageFailure>> {
        Some(EasyLauncher::live_frame_image(self, identity, version))
    }
    fn close_map(&self) -> Option<Py<Value>> {
        Some(EasyLauncher::close_map(self))
    }
    fn stop_movement(&self) -> Option<Py<Value>> {
        Some(EasyLauncher::stop_movement(self))
    }
}

impl StartupAdapter for EasyLauncher {
    fn startup_snapshot(&self) -> Py<Value> {
        Ok(EasyLauncher::startup_snapshot(self))
    }
    fn retry_connection(&self) -> Py<Value> {
        Ok(EasyLauncher::retry_connection(self))
    }
    fn set_focus_handover(&self, enabled: &Value) -> Py<Value> {
        Ok(EasyLauncher::set_focus_handover(self, enabled))
    }
    fn today_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::today_snapshot(self)))
    }
    fn features_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::features_snapshot(self)))
    }
    fn set_feature(&self, feature: &str, enabled: bool) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::set_feature(self, feature, &json!(enabled))))
    }
    fn fit_game_window(&self) -> Option<Py<Value>> {
        Some(Ok(EasyLauncher::fit_game_window(self)))
    }
}

// ---------------------------------------------------------------- one dashboard per workspace

fn same_path(a: &Path, b: &Path) -> bool {
    resolve(a).to_string_lossy().to_lowercase() == resolve(b).to_string_lossy().to_lowercase()
}

/// `urlopen(url, timeout=.5).read(65537)` for a plain `http://127.0.0.1:port/...` URL: the
/// body of a 2xx answer, `None` on any failure.
fn http_get(url: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://")?;
    let (netloc, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(n, p)| (n, format!("/{p}")));
    let port: u16 = netloc.rsplit_once(':').map_or(Some(80), |(_, p)| p.parse().ok())?;
    let timeout = Duration::from_millis(500);
    let mut stream = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {netloc}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut response = Vec::new();
    stream.take(1 << 20).read_to_end(&mut response).ok()?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&response[..split]);
    let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    (200..300).contains(&status).then(|| response[split + 4..].to_vec())
}

/// `urlsplit(url)` checks: plain http on 127.0.0.1, no credentials, the root path, no query.
fn loopback_root(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("http") {
        return false;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (netloc, tail) = rest.split_at(end);
    if netloc.contains('@') || tail.contains(['?', '#']) || !(tail.is_empty() || tail == "/") {
        return false;
    }
    let host = netloc.rsplit_once(':').map_or(netloc, |(h, _)| h);
    host.eq_ignore_ascii_case("127.0.0.1")
}

pub type Fetch<'a> = &'a dyn Fn(&str) -> Option<Value>;

/// GET-only reuse of our nonce-identified workspace listener, never a kill.
pub fn compatible_listener(metadata: &Path, workspace: &Path, runs_root: &Path, fetch: Option<Fetch>) -> Option<String> {
    let row: Value = serde_json::from_slice(&std::fs::read(metadata).ok()?).ok()?;
    let row = row.as_object()?;
    let instance = row.get("instance_id").and_then(Value::as_str).filter(|i| i.chars().count() == 32)?;
    let url = row.get("url")?.as_str()?;
    if !loopback_root(url) {
        return None;
    }
    let endpoint = format!("{url}api/startup");
    let state = match fetch {
        Some(fetch) => fetch(&endpoint)?,
        None => {
            let data = http_get(&endpoint)?;
            if data.len() > 65536 {
                return None;
            }
            serde_json::from_slice(&data).ok()?
        }
    };
    let state = state.as_object()?;
    let text = |name: &str| state.get(name).and_then(Value::as_str);
    (text("protocol") == Some(PROTOCOL) && text("service_kind") == Some(SERVICE_KIND) && text("instance_id") == Some(instance)
        && same_path(Path::new(text("workspace")?), workspace) && same_path(Path::new(text("runs_root")?), runs_root))
        .then(|| url.to_string())
}

/// OS-released lock prevents two launchers owning inputs in one workspace.
pub struct WorkspaceLease {
    pub path: PathBuf,
    stream: Option<std::fs::File>,
}

impl WorkspaceLease {
    pub fn new(path: &Path) -> Self {
        WorkspaceLease { path: path.to_path_buf(), stream: None }
    }

    pub fn acquire(&mut self) -> std::io::Result<bool> {
        use std::io::Write;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut stream = std::fs::OpenOptions::new().read(true).append(true).create(true).open(&self.path)?;
        if stream.metadata()?.len() == 0 {
            stream.write_all(b"0")?;
            stream.flush()?;
        }
        if stream.try_lock().is_err() {
            return Ok(false);
        }
        self.stream = Some(stream);
        Ok(true)
    }

    pub fn close(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.unlock();
        }
    }
}

// ---------------------------------------------------------------- main

/// The command line (`easy_launcher.main`'s arguments).
#[derive(Debug, Clone)]
pub struct Args {
    pub workspace: PathBuf,
    pub runs_root: Option<PathBuf>,
    pub port: u16,
    /// Start or reuse the observer without opening the side panel, a browser, or taking desktop focus.
    pub no_browser: bool,
    /// Also open the full dashboard in the default browser.
    pub dashboard: bool,
}

const USAGE: &str = "usage: bsgo-dashboard [-h] [--workspace WORKSPACE] [--runs-root RUNS_ROOT] [--port PORT] [--no-browser] [--dashboard]";

/// argparse's parse: `Err((exit code, text))` for help (0) or a usage error (2).
pub fn parse_args(argv: &[String], default_workspace: &Path) -> Result<Args, (i32, String)> {
    let mut args = Args { workspace: default_workspace.to_path_buf(), runs_root: None, port: 8765, no_browser: false, dashboard: false };
    let error = |message: String| (2, format!("{USAGE}\nbsgo-dashboard: error: {message}"));
    let mut items = argv.iter();
    while let Some(arg) = items.next() {
        let (name, inline) = arg.split_once('=').map_or((arg.as_str(), None), |(n, v)| (n, Some(v.to_string())));
        let mut value = || inline.clone().or_else(|| items.next().cloned()).ok_or_else(|| error(format!("argument {name}: expected one argument")));
        match name {
            "-h" | "--help" => return Err((0, format!("{USAGE}\n\nOne-command Manual dashboard startup; discovering a window never sends input."))),
            "--workspace" => args.workspace = PathBuf::from(value()?),
            "--runs-root" => args.runs_root = Some(PathBuf::from(value()?)),
            "--port" => {
                let text = value()?;
                let port: i64 = text.trim().parse().map_err(|_| error(format!("argument --port: invalid int value: '{text}'")))?;
                if !(0..=65535).contains(&port) {
                    return Err(error("port must be0..65535".into()));
                }
                args.port = port as u16;
            }
            "--no-browser" => args.no_browser = true,
            "--dashboard" => args.dashboard = true,
            other => return Err(error(format!("unrecognized arguments: {other}"))),
        }
    }
    Ok(args)
}

/// What `run` touches on the desktop, injectable for a test.
pub struct Launch {
    pub panel: Arc<SidePanel>,
    /// `open_panel(url)` for a repeat launch: whether the panel app started.
    pub open_panel: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// `webbrowser.open(url)`.
    pub browser: Box<dyn Fn(&str) + Send + Sync>,
    pub launcher: LauncherOptions,
    /// Set to end the dashboard as Ctrl+C does.
    pub stop: Arc<Event>,
    /// Python's `print(..., flush=True)`.
    pub print: Box<dyn Fn(&str) + Send + Sync>,
}

#[cfg(windows)]
impl Default for Launch {
    fn default() -> Self {
        Launch {
            panel: Arc::new(SidePanel::default()),
            open_panel: Box::new(|url| crate::dock_window::open_panel(url, &crate::dock_window::panel_app(), crate::dock_window::popen)
                .unwrap_or_else(|e| panic!("OSError: {e}")).is_some()),
            browser: Box::new(open_browser),
            launcher: LauncherOptions::default(),
            stop: Arc::new(Event::new()),
            print: Box::new(|text| println!("{text}")),
        }
    }
}

/// `webbrowser.open(url)`: the default browser, as the shell opens a link.
pub fn open_browser(url: &str) {
    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
}

/// Reads of the game come before background work. Live 2026-12-20: with builds holding every core a
/// frame took 2-3 s to read, past the 2 s a scan accepts, so 59 of 69 scans were refused and a full
/// field was called dry; at this priority, under the same load, reads took 0.4-0.7 s. The programs
/// the dashboard starts (a restart's build, a hand-over) stay at normal priority.
#[cfg(windows)]
fn run_ahead_of_builds() {
    use windows::Win32::System::Threading::{ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
    // SAFETY: changes this process's own priority class.
    if let Err(error) = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) } {
        event_log::emit("launcher", "priority_unchanged", None, json!({"error": error.message()}));
    }
}

/// The dashboard: reuse this workspace's running one, or serve one until stopped. The exit code.
pub fn run(args: &Args, launch: Launch) -> Result<i32, Exception> {
    let io = |e: std::io::Error| Exception::new("OSError", e.to_string());
    let workspace = resolve(&args.workspace);
    let runs_root = match &args.runs_root {
        Some(root) => resolve(root),
        None => workspace.join("logs").join("mining").join("live-20261003"),
    };
    let local = workspace.join("logs").join("mining").join("dashboard-launcher");
    std::fs::create_dir_all(&local).map_err(io)?;
    let metadata = local.join("listener.json");
    let tailnet = match std::fs::read(local.join("tailnet.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        read => {
            let parsed = read.ok().and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                .and_then(|row| {
                    let row = row.as_object()?;
                    if row.keys().any(|k| k != "origin" && k != "login") {
                        return None;
                    }
                    TailnetAccess::new(row.get("origin")?.as_str()?, row.get("login")?.as_str()?).ok()
                });
            match parsed {
                Some(access) => Some(access),
                None => {
                    (launch.print)(&format!("{USAGE}\nbsgo-dashboard: error: tailnet.json must contain a Tailscale HTTPS origin and login"));
                    return Ok(2);
                }
            }
        }
    };
    let show = |url: &str| {
        if args.no_browser {
            return;
        }
        // A running instance keeps the panel docked; a repeat launch only reopens it.
        let opened = (launch.open_panel)(url.trim_end_matches('/'));
        if args.dashboard || !opened {
            (launch.browser)(url);
        }
    };
    if let Some(existing) = compatible_listener(&metadata, &workspace, &runs_root, None) {
        show(&existing);
        return Ok(0);
    }
    let mut lease = WorkspaceLease::new(&local.join("workspace.lock"));
    if !lease.acquire().map_err(io)? {
        for _ in 0..20 {
            if let Some(existing) = compatible_listener(&metadata, &workspace, &runs_root, None) {
                show(&existing);
                return Ok(0);
            }
            sleep(0.1);
        }
        (launch.print)("Another dashboard startup owns this workspace. Retry shortly; no process was stopped.");
        return Ok(1);
    }
    // Old runs' images go once per start (log_retention.rs); the JSON stays.
    {
        let runs_root = runs_root.clone();
        std::thread::Builder::new().name("log-retention".into())
            .spawn(move || { crate::log_retention::prune_images(&runs_root, 10, 5_000_000_000, false); }).map_err(io)?;
    }
    let launcher = EasyLauncher::new(&workspace, &runs_root, launch.launcher).map_err(io)?;
    // One event log per dashboard start (event_log.rs; read with `wingman log`).
    event_log::start(local.join("events").join(format!("{}{}.jsonl", chrono::Utc::now().format("%Y%m%d-%H%M%S-"),
                                                       &launcher.instance_id[..8])));
    run_ahead_of_builds();
    event_log::emit("launcher", "launcher_started", None, json!({"pid": std::process::id(),
        "workspace": workspace.display().to_string(), "runs_root": runs_root.display().to_string(), "no_browser": args.no_browser}));
    let panel = launch.panel;
    let mut serving: Option<(crate::http::Shutdown, JoinHandle<()>)> = None;
    let outcome = (|| -> Result<(), Exception> {
        let adapters = |tailnet: Option<TailnetAccess>| Adapters {
            action_adapter: Some(launcher.clone() as Arc<dyn ActionAdapter>),
            startup_adapter: Some(launcher.clone() as Arc<dyn crate::observer_ui::StartupAdapter>),
            dock_adapter: Some(panel.clone() as Arc<dyn crate::observer_ui::DockAdapter>),
            tailnet, ..Default::default()
        };
        // An unknown/legacy listener is left alone; the new dashboard gets
        // a free loopback port rather than replacing someone else's server.
        let server = match make_server(&runs_root, args.port, adapters(tailnet)) {
            Ok(server) => server,
            Err(_) => make_server(&runs_root, 0, adapters(None)).map_err(io)?,
        };
        let url = format!("http://127.0.0.1:{}/", server.server_port());
        let observer = server.observer.clone();
        let handle = server.shutdown_handle();
        let temporary = metadata.with_extension("tmp");
        let row = json!({"url": url, "instance_id": launcher.instance_id, "pid": std::process::id(),
                         "workspace": workspace.display().to_string(), "runs_root": runs_root.display().to_string()});
        let written = std::fs::write(&temporary, pyjson::dumps(&row, pyjson::DEFAULT).unwrap_or_default())
            .and_then(|_| std::fs::rename(&temporary, &metadata));
        if let Err(error) = written {
            drop(server); // server_close: the listener closes unserved
            return Err(io(error));
        }
        let thread = std::thread::Builder::new().name("manual-dashboard-http".into())
            .spawn(move || server.serve_forever()).map_err(io)?;
        serving = Some((handle, thread));
        (launch.print)(&format!("Mining dashboard: {url}"));
        event_log::emit("launcher", "dashboard_listening", None, json!({"url": url}));
        // Hotkeys never send game input: F8 stops everything, F9-F11 are requests the panel checks.
        let registered = panel.start_hotkeys(Arc::new(move || observer.hotkey_stop_everything().map_err(|e| e.kind)));
        // Snap any Wingman window to the game's screen, even one opened by a repeat launch.
        panel.follower.start();
        let keys = registered.as_object().map(|keys| keys.iter()
            .map(|(key, ok)| format!("{key} {}", if *ok == json!(true) { "ready" } else { "unavailable" }))
            .collect::<Vec<_>>().join(", ")).unwrap_or_default();
        (launch.print)(&format!("Hotkeys: {keys}"));
        event_log::emit("launcher", "hotkeys_registered", None, json!({"registered": registered}));
        if !args.no_browser {
            let opened = panel.open(&url);
            if args.dashboard || !opened {
                (launch.browser)(&url);
            }
        }
        launcher.retry_connection();
        {
            let launcher = launcher.clone();
            std::thread::Builder::new().name("game-window-watch".into()).spawn(move || launcher.watch_game(5.)).map_err(io)?;
        }
        while serving.as_ref().is_some_and(|(_, t)| !t.is_finished()) {
            if launch.stop.wait(Some(0.5)) {
                event_log::emit("launcher", "launcher_interrupted", None, Value::Null);
                break;
            }
        }
        Ok(())
    })();
    if let Err(exc) = &outcome {
        event_log::error("launcher", "launcher_error", exc, None, Value::Null);
    }
    panel.close();
    let clean = launcher.close(45.);
    event_log::emit("launcher", "launcher_exited", None, json!({"clean": clean}));
    if let Some((handle, thread)) = serving {
        handle.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !thread.is_finished() && Instant::now() < deadline {
            sleep(0.01);
        }
    }
    lease.close();
    outcome?;
    if !clean {
        (launch.print)("Manual action cleanup is unresolved; the app cannot certify that the ship stopped.");
    }
    Ok(if clean { 0 } else { 1 })
}

/// `bsgo-dashboard [--workspace ...] [--port ...] [--no-browser] [--dashboard]`: the exit code.
#[cfg(windows)]
pub fn main(argv: &[String]) -> i32 {
    let args = match parse_args(argv, &crate::repo::root()) {
        Ok(args) => args,
        Err((code, text)) => {
            if code == 0 { println!("{text}") } else { eprintln!("{text}") }
            return code;
        }
    };
    let launch = Launch::default();
    on_ctrl_c(Arc::clone(&launch.stop));
    match run(&args, launch) {
        Ok(code) => code,
        Err(exc) => {
            eprintln!("{}", exc.described());
            1
        }
    }
}

/// Ctrl+C or closing the console ends the dashboard through its cleanup (Python's KeyboardInterrupt).
#[cfg(windows)]
fn on_ctrl_c(stop: Arc<Event>) {
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    use windows::core::BOOL;
    static STOP: std::sync::OnceLock<Arc<Event>> = std::sync::OnceLock::new();
    unsafe extern "system" fn handler(_kind: u32) -> BOOL {
        if let Some(stop) = STOP.get() {
            stop.set();
        }
        BOOL(1)
    }
    if STOP.set(stop).is_ok() {
        // SAFETY: registers a handler that only sets an Event.
        let _ = unsafe { SetConsoleCtrlHandler(Some(handler), true) };
    }
}
