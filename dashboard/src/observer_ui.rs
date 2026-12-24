//! The local dashboard server: its pages, its API and the run history it reads
//! (`observer_ui.py`). Responses are byte for byte the Python server's (checked by
//! tests/observer_http_parity.rs against dashboard/parity/observer_http.py), except the
//! `Server:` header.
//!
//! Deviations from Python:
//! - Python's duck-typed adapters are traits. A method Python looks up with `getattr(x, name,
//!   None)` returns `Option` here (`None`: the adapter has no such method); `hasattr(actions,
//!   "stop_everything")` is `ActionAdapter::has_stop_everything`. A raised exception is an
//!   `Err(Exception)` whose kind is the `cause` the API reports.
//! - Where Python would raise outside a `try` (a malformed adapter answer, an unreadable page
//!   file) the connection is closed without a response, as Python's handler crash does.
//! - Request bodies are read as Python's `json.loads(bytes)` does (UTF-8/16/32 detection, a
//!   UTF-8 BOM), but JSON values a `serde_json::Value` cannot hold are refused as invalid JSON
//!   (`invalid_mode_request`) where Python would accept them: `NaN`/`Infinity`, numbers beyond
//!   the float range, integers beyond 64 bits (these become floats), lone surrogate escapes
//!   and nesting deeper than 128. Run files with such values read as unreadable (`None`).
//! - Static pages are read on every request from `dashboard/assets` in the checkout found at
//!   run time (`repo::root`), so a page edit shows on the next load.

use crate::activities::{ActivitySwitch, Client};
use crate::ammo_restock::{self, RestockSetting};
use crate::auto_repair::{self, RepairSetting};
use crate::clock;
use crate::exception::Exception;
use crate::game_observation::game_state_view;
use crate::game_observation::py::{self, Num, truthy};
use crate::http::{self, Request, Responder, Server};
use crate::live_frame::LiveImageError;
use crate::manual_assist::ManualAssistController;
use crate::npc_farm_demo::NpcFarmDemo;
use crate::observation_api::{observation_schema, observation_snapshot};
use crate::pyjson;
use crate::side_panel::SidePanel;
use crate::wingman::Wingman;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// A Python call: its result or the exception it raised.
pub type Py<T> = Result<T, Exception>;

pub const MAX_JSON_BYTES: u64 = 8 * 1024 * 1024;
pub const MANUAL_ROUTINES: [&str; 13] = ["scan_nearby_unscanned", "auto_scan_selected", "scan_selected",
    "approach_current_target", "npc_fight", "scan_field", "auto_mine", "spectris_farm",
    "ship_change", "travel", "fly_to", "ui_probe", "gear_change"];
const TOGGLES: [&str; 10] = ["scan_nearby_unscanned", "auto_scan_selected", "scan_field", "auto_mine",
    "spectris_farm", "ship_change", "travel", "fly_to", "ui_probe", "gear_change"];
const POST_PATHS: [&str; 10] = ["/api/control-mode", "/api/manual-actions", "/api/startup", "/api/features",
    "/api/npc-farm", "/api/mining-resources", "/api/auto-repair", "/api/ammo-restock", "/api/dock", "/api/activity"];
const CSP: &str = "default-src 'self'; img-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'self'";

/// The folder Python serves the pages from.
pub fn asset_dir() -> PathBuf {
    crate::repo::root().join("dashboard").join("assets")
}

/// `observer.html`.
pub fn html_path() -> PathBuf {
    asset_dir().join("observer.html")
}

/// `dock.html`.
pub fn dock_html_path() -> PathBuf {
    asset_dir().join("dock.html")
}

// ---------------------------------------------------------------- Python helpers

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `value.get(key)` on a value that must be a dict (`AttributeError` otherwise).
fn dict_get<'a>(value: &'a Value, key: &str) -> Py<&'a Value> {
    match value {
        Value::Object(map) => Ok(map.get(key).unwrap_or(&py::NULL)),
        other => Err(Exception::new("AttributeError", format!("'{}' object has no attribute 'get'", type_name(other)))),
    }
}

/// `{**value}`: a copy of a mapping (`TypeError` otherwise).
fn mapping(value: Value) -> Py<Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(Exception::new("TypeError", format!("'{}' object is not a mapping", type_name(&other)))),
    }
}

/// `value[key] = item` on a value that must be a dict (`TypeError` otherwise).
fn set_item(value: &mut Value, key: &str, item: Value) -> Py<()> {
    match value {
        Value::Object(map) => {
            map.insert(key.into(), item);
            Ok(())
        }
        other => Err(Exception::new("TypeError", format!("'{}' object does not support item assignment", type_name(other)))),
    }
}

/// `value[key]` (`KeyError` for a missing key, `TypeError` for a non-dict).
fn item<'a>(value: &'a Value, key: &str) -> Py<&'a Value> {
    match value {
        Value::Object(map) => map.get(key).ok_or_else(|| Exception::new("KeyError", format!("'{key}'"))),
        other => Err(Exception::new("TypeError", format!("'{}' object is not subscriptable", type_name(other)))),
    }
}

/// `dict.items()` on a value that must be a dict.
fn items(value: &Value) -> Py<&Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(Exception::new("AttributeError", format!("'{}' object has no attribute 'items'", type_name(other)))),
    }
}

fn os_error(error: std::io::Error) -> Exception {
    Exception::new("OSError", error.to_string())
}

/// `int(text)` for a header value: surrounding whitespace, a sign, digits with single
/// underscores between them. `None` is Python's `ValueError`.
fn py_int(text: &str) -> Option<i128> {
    let space = |c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c);
    let text = text.trim_matches(space);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__")
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return None;
    }
    let mut value: i128 = 0;
    for b in digits.bytes().filter(|b| *b != b'_') {
        value = value.saturating_mul(10).saturating_add((b - b'0') as i128);
    }
    Some(if negative { -value } else { value })
}

/// `json.loads(data)` for bytes: Python's encoding detection, then the JSON text.
pub fn py_loads(data: &[u8]) -> Option<Value> {
    let utf16 = |bytes: &[u8], big: bool| -> Option<String> {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units = bytes.chunks(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
        char::decode_utf16(units).collect::<Result<String, _>>().ok()
    };
    let utf32 = |bytes: &[u8], big: bool| -> Option<String> {
        if !bytes.len().is_multiple_of(4) {
            return None;
        }
        bytes.chunks(4).map(|c| {
            let code = if big { u32::from_be_bytes([c[0], c[1], c[2], c[3]]) } else { u32::from_le_bytes([c[0], c[1], c[2], c[3]]) };
            char::from_u32(code)
        }).collect()
    };
    let text = if data.starts_with(&[0, 0, 0xfe, 0xff]) {
        utf32(&data[4..], true)
    } else if data.starts_with(&[0xff, 0xfe, 0, 0]) {
        utf32(&data[4..], false)
    } else if data.starts_with(&[0xfe, 0xff]) {
        utf16(&data[2..], true)
    } else if data.starts_with(&[0xff, 0xfe]) {
        utf16(&data[2..], false)
    } else if data.starts_with(&[0xef, 0xbb, 0xbf]) {
        String::from_utf8(data[3..].to_vec()).ok()
    } else if data.len() >= 4 && data[0] == 0 {
        if data[1] != 0 { utf16(data, true) } else { utf32(data, true) }
    } else if data.len() >= 4 && data[1] == 0 {
        if data[2] != 0 || data[3] != 0 { utf16(data, false) } else { utf32(data, false) }
    } else if data.len() == 2 && data[0] == 0 {
        utf16(data, true)
    } else if data.len() == 2 && data[1] == 0 {
        utf16(data, false)
    } else {
        String::from_utf8(data.to_vec()).ok()
    }?;
    if text.starts_with('\u{feff}') {
        return None;
    }
    serde_json::from_str(&text).ok()
}

/// `json.loads(path.read_text(encoding="utf-8"))`; `None` for any failure.
fn read_json_text(path: &Path) -> Option<Value> {
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// `_json_file(path)`: a run's JSON file, `None` when missing, too large or unreadable.
fn json_file(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_JSON_BYTES {
        return None;
    }
    read_json_text(path)
}

/// Python's `Path.resolve()` (non-strict) on Windows: absolute and normalised, links and
/// casing resolved as far as the path exists, the rest appended as given.
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut head = absolute.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(found) = std::fs::canonicalize(&head) {
            let mut out = strip_verbatim(found);
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (head.file_name().map(|n| n.to_os_string()), head.parent().map(Path::to_path_buf)) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                head = parent;
            }
            _ => return absolute,
        }
    }
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Windows path equality: case-insensitive, as `WindowsPath.__eq__`.
fn path_key(path: &Path) -> Vec<String> {
    path.components().map(|c| match c {
        Component::Normal(n) => n.to_string_lossy().to_lowercase(),
        other => other.as_os_str().to_string_lossy().to_lowercase(),
    }).collect()
}

/// `_inside(path, parent)`: the resolved path lies in the resolved parent.
fn inside(path: &Path, parent: &Path) -> bool {
    let (child, parent) = (path_key(&resolve(path)), path_key(&resolve(parent)));
    child.len() >= parent.len() && child[..parent.len()] == parent[..]
}

fn mtime_ns(path: &Path) -> Option<i128> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    })
}

fn time_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0., |d| d.as_secs_f64())
}

fn iso_utc(seconds: i64, micros: u32) -> String {
    let at = chrono::DateTime::from_timestamp(seconds, 0).unwrap_or_default();
    if micros == 0 {
        at.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        format!("{}.{micros:06}+00:00", at.format("%Y-%m-%dT%H:%M:%S"))
    }
}

/// `datetime.fromtimestamp(t, timezone.utc).isoformat()`: microseconds rounded half to even.
pub fn utc_isoformat_from(t: f64) -> String {
    let (mut int_part, mut micros) = (t.trunc(), t.fract() * 1e6);
    let rounded = micros.round();
    micros = if (micros - rounded).abs() == 0.5 { 2.0 * (micros / 2.0).round() } else { rounded };
    if micros >= 1e6 {
        micros -= 1e6;
        int_part += 1.0;
    } else if micros < 0.0 {
        micros += 1e6;
        int_part -= 1.0;
    }
    iso_utc(int_part as i64, micros as u32)
}

/// `datetime.now(timezone.utc).isoformat()`.
pub fn utc_now_isoformat() -> String {
    let now = chrono::Utc::now();
    iso_utc(now.timestamp(), now.timestamp_subsec_micros())
}

fn run_name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty() && bytes.len() <= 128 && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

fn numbered_name_ok(name: &str, extension: &str) -> bool {
    name.strip_prefix("observation-").and_then(|rest| rest.strip_suffix(extension))
        .is_some_and(|digits| digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn image_name_ok(name: &str) -> bool {
    numbered_name_ok(name, ".png")
}

/// `PurePosixPath(relative).parts`.
fn posix_parts(relative: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let rest = if relative.starts_with("//") && !relative.starts_with("///") {
        parts.push("//");
        &relative[2..]
    } else if relative.starts_with('/') {
        parts.push("/");
        relative.trim_start_matches('/')
    } else {
        relative
    };
    parts.extend(rest.split('/').filter(|p| !p.is_empty() && *p != "."));
    parts
}

// ---------------------------------------------------------------- TailnetAccess

/// The one Tailscale Serve origin and login the dashboard answers besides 127.0.0.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetAccess {
    pub origin: String,
    pub login: String,
}

impl TailnetAccess {
    pub fn new(origin: &str, login: &str) -> Py<TailnetAccess> {
        let label = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let Some(rest) = origin.strip_prefix("https://") else { return Err(Exception::value("expected a Tailscale HTTPS origin")) };
        let (host, port) = match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        };
        let host_ok = host.strip_suffix(".ts.net").and_then(|h| h.split_once('.'))
            .is_some_and(|(a, b)| label(a) && label(b));
        let port_ok = port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()) && !p.starts_with('0'));
        if !host_ok || !port_ok {
            return Err(Exception::value("expected a Tailscale HTTPS origin"));
        }
        if let Some(port) = port.map(|p| p.parse::<u32>().unwrap()) {
            if port > 65535 {
                return Err(Exception::value("Port out of range 0-65535"));
            }
            if port == 443 {
                return Err(Exception::value("omit the default HTTPS port from the origin"));
            }
        }
        if login.is_empty() || login != login.trim() {
            return Err(Exception::value("expected a Tailscale login"));
        }
        Ok(TailnetAccess { origin: origin.into(), login: login.into() })
    }

    /// `urlsplit(origin).netloc`.
    pub fn host(&self) -> &str {
        &self.origin["https://".len()..]
    }
}

// ---------------------------------------------------------------- adapters

/// What the dashboard reads the game observation from (`game_state_snapshot`).
pub trait ObservationAdapter: Send + Sync {
    fn game_state_snapshot(&self) -> Option<Py<Value>> {
        None
    }
}

/// The owner of the Manual routines (Python's `action_adapter`).
pub trait ActionAdapter: ObservationAdapter {
    fn actions_snapshot(&self) -> Py<Value>;
    fn start_action(&self, name: &str, request: Value) -> Py<Value>;
    fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value>;
    /// `hasattr(actions, "stop_everything")`.
    fn has_stop_everything(&self) -> bool {
        false
    }
    fn stop_everything(&self, _source: &str) -> Option<Py<Value>> {
        None
    }
    fn focus_handover_snapshot(&self) -> Option<Py<Value>> {
        None
    }
    fn set_focus_handover(&self, _enabled: &Value) -> Option<Py<Value>> {
        None
    }
    fn live_frame_snapshot(&self) -> Option<Py<Value>> {
        None
    }
    fn live_frame_image(&self, _identity: &str, _version: u64) -> Option<Result<(Vec<u8>, String), ImageFailure>> {
        None
    }
    fn close_map(&self) -> Option<Py<Value>> {
        None
    }
    fn stop_movement(&self) -> Option<Py<Value>> {
        None
    }
}

/// Why a live image was not returned: the store's refusal or another exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFailure {
    Live(LiveImageError),
    Other(Exception),
}

/// The control-mode owner (Python's `mode_controller`).
pub trait ModeController: Send + Sync {
    fn snapshot(&self) -> Py<Value>;
    fn request(&self, mode: &str) -> Py<Value>;
}

/// The launcher's connection state and controls (Python's `startup_adapter`).
pub trait StartupAdapter: Send + Sync {
    fn startup_snapshot(&self) -> Py<Value>;
    fn retry_connection(&self) -> Py<Value>;
    fn set_focus_handover(&self, enabled: &Value) -> Py<Value>;
    fn today_snapshot(&self) -> Option<Py<Value>> {
        None
    }
    fn features_snapshot(&self) -> Option<Py<Value>> {
        None
    }
    fn set_feature(&self, _feature: &str, _enabled: bool) -> Option<Py<Value>> {
        None
    }
    fn fit_game_window(&self) -> Option<Py<Value>> {
        None
    }
}

/// The side panel (Python's `dock_adapter`).
pub trait DockAdapter: Send + Sync {
    fn dock_snapshot(&self) -> Option<Py<Value>>;
    fn claim_hotkey(&self, sequence: &Value) -> Option<Py<Value>>;
}

impl DockAdapter for SidePanel {
    fn dock_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(SidePanel::dock_snapshot(self)))
    }

    fn claim_hotkey(&self, sequence: &Value) -> Option<Py<Value>> {
        Some(Ok(SidePanel::claim_hotkey(self, sequence)))
    }
}

impl ObservationAdapter for Arc<ManualAssistController> {}

impl ActionAdapter for Arc<ManualAssistController> {
    fn actions_snapshot(&self) -> Py<Value> {
        Ok(ManualAssistController::actions_snapshot(self))
    }

    fn start_action(&self, name: &str, request: Value) -> Py<Value> {
        ManualAssistController::start_action(self, name, Some(&request))
    }

    fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value> {
        Ok(ManualAssistController::stop_action(self, name, true, source, None))
    }

    fn has_stop_everything(&self) -> bool {
        true
    }

    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        Some(Ok(ManualAssistController::stop_everything(self, source)))
    }

    fn focus_handover_snapshot(&self) -> Option<Py<Value>> {
        Some(Ok(ManualAssistController::focus_handover_snapshot(self)))
    }

    fn set_focus_handover(&self, enabled: &Value) -> Option<Py<Value>> {
        Some(Ok(ManualAssistController::set_focus_handover(self, enabled)))
    }

    fn close_map(&self) -> Option<Py<Value>> {
        Some(ManualAssistController::close_map(self))
    }

    fn stop_movement(&self) -> Option<Py<Value>> {
        Some(ManualAssistController::stop_movement(self))
    }
}

/// Honest action status when the observer has no native routine owner.
pub struct UnattachedManualActions;

impl ObservationAdapter for UnattachedManualActions {}

impl UnattachedManualActions {
    pub fn snapshot() -> Value {
        let mut routines = Map::new();
        for name in MANUAL_ROUTINES {
            routines.insert(name.into(), json!({"kind": if TOGGLES.contains(&name) { "toggle" } else { "once" },
                "available": false, "ready": false, "reason": "controller_not_attached", "active": false,
                "state": "unavailable", "phase": null, "processing": null, "waiting_for": null,
                "expected_next_step": null, "result": null, "error": null}));
        }
        json!({"actual_mode": "manual", "app_control_enabled": false, "decisions_enabled": false,
               "attached_controller": null, "routine_decisions_enabled": false, "assessment_context": null,
               "ownership": {"owner": null, "state": "idle", "input_scope": null, "run_id": null},
               "routines": routines, "last_input_intent": null, "last_input_delivery": null,
               "last_confirmed_effect": null})
    }
}

impl ActionAdapter for UnattachedManualActions {
    fn actions_snapshot(&self) -> Py<Value> {
        Ok(Self::snapshot())
    }

    fn start_action(&self, _name: &str, _request: Value) -> Py<Value> {
        Ok(json!({"accepted": false, "reason": "controller_not_attached", "state": Self::snapshot()}))
    }

    fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
        Ok(json!({"accepted": false, "reason": "controller_not_attached", "state": Self::snapshot()}))
    }
}

/// A historical observer cannot attach to or control a game session.
pub struct UnattachedStartup;

impl StartupAdapter for UnattachedStartup {
    fn startup_snapshot(&self) -> Py<Value> {
        Ok(json!({"protocol": "bsgo-manual-assist-launcher-v1", "phase": "unattached",
                  "reason": "launcher_not_attached", "retry_available": false, "game": null}))
    }

    fn retry_connection(&self) -> Py<Value> {
        Ok(json!({"accepted": false, "reason": "launcher_not_attached"}))
    }

    fn set_focus_handover(&self, _enabled: &Value) -> Py<Value> {
        Ok(json!({"accepted": false, "reason": "launcher_not_attached"}))
    }
}

/// Startup controls for a pre-pinned advanced Manual-assist session.
pub struct AttachedSessionStartup {
    actions: Arc<dyn ActionAdapter>,
    pub instance_id: String,
}

impl AttachedSessionStartup {
    pub fn new(actions: Arc<dyn ActionAdapter>) -> Self {
        AttachedSessionStartup { actions, instance_id: uuid::Uuid::new_v4().simple().to_string() }
    }
}

impl StartupAdapter for AttachedSessionStartup {
    fn startup_snapshot(&self) -> Py<Value> {
        let focus = match self.actions.focus_handover_snapshot() {
            Some(snapshot) => snapshot?,
            None => json!({"enabled": false, "available": false, "reason": "focus_handover_not_attached"}),
        };
        Ok(json!({"protocol": "bsgo-manual-assist-launcher-v1", "instance_id": self.instance_id,
                  "phase": "connected", "reason": null, "retry_available": false,
                  "game": {"connection_id": self.instance_id, "description": "pinned Manual-assist session"},
                  "focus_handover": focus}))
    }

    fn retry_connection(&self) -> Py<Value> {
        Ok(json!({"accepted": false, "reason": "pinned_session_retry_unavailable"}))
    }

    fn set_focus_handover(&self, enabled: &Value) -> Py<Value> {
        self.actions.set_focus_handover(enabled)
            .unwrap_or_else(|| Ok(json!({"accepted": false, "reason": "focus_handover_not_attached"})))
    }
}

/// Explicitly rejects handover when the observer has no control owner.
pub struct UnattachedModeController {
    state: Mutex<(String, Value)>,
    actions: Option<Arc<dyn ActionAdapter>>,
}

impl UnattachedModeController {
    pub fn new(actions: Option<Arc<dyn ActionAdapter>>) -> Self {
        UnattachedModeController { state: Mutex::new(("manual".into(), Value::Null)), actions }
    }
}

impl ModeController for UnattachedModeController {
    fn snapshot(&self) -> Py<Value> {
        let action_state = match &self.actions {
            Some(actions) => actions.actions_snapshot()?,
            None => json!({}),
        };
        let app_control = py::is_true(dict_get(&action_state, "app_control_enabled")?);
        let ownership = dict_get(&action_state, "ownership")?.clone();
        let routine_decisions = py::is_true(dict_get(&action_state, "routine_decisions_enabled")?);
        let attached = dict_get(&action_state, "attached_controller")?.clone();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(json!({"actual_mode": "manual", "requested_mode": state.0, "pending": false,
                  "app_control_enabled": app_control, "decisions_enabled": false,
                  "mission_decisions_owner": "human", "routine_ownership": ownership,
                  "routine_decisions_enabled": routine_decisions, "attached_controller": attached,
                  "autopilot_available": false, "reason": "autopilot_controller_not_attached",
                  "handover_blocker": "autopilot_controller_not_attached", "last_ack": state.1}))
    }

    fn request(&self, mode: &str) -> Py<Value> {
        let manual = mode == "manual";
        let reason = if manual { Value::Null } else { json!("autopilot_controller_not_attached") };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            *state = (mode.into(), json!({"requested_mode": mode, "accepted": manual, "reason": reason,
                                          "at_utc": utc_now_isoformat()}));
        }
        let state = self.snapshot()?;
        Ok(json!({"accepted": manual, "state": state, "reason": reason}))
    }
}

// ---------------------------------------------------------------- run history

fn result_summary(result: &Value) -> Value {
    let Value::Object(result) = result else { return Value::Null };
    let mut summary = Map::new();
    for name in ["state", "reason", "first_blocker", "warning", "firing_state_after_probe", "mining_ready",
                 "final_stop_observed", "final_stop_distance", "observed_reduced_speed", "brake_reason",
                 "firing_effect_verified", "selection_effect_verified", "scan_effect_verified",
                 "cancel_requested", "first_rejection"] {
        if let Some(value) = result.get(name) {
            summary.insert(name.into(), value.clone());
        }
    }
    for name in ["acceleration_requests", "transition_requests", "wheel_requests", "brake_requests", "deliveries",
                 "post_acceleration_motion_sequences"] {
        if let Some(Value::Array(rows)) = result.get(name) {
            summary.insert(format!("{name}_count"), json!(rows.len()));
        }
    }
    Value::Object(summary)
}

/// The run packages under one runs root, read-only.
pub struct ObserverIndex {
    pub root: PathBuf,
    freshness: Mutex<HashMap<String, (i128, f64, f64)>>,
}

impl ObserverIndex {
    pub fn new(runs_root: &Path) -> Self {
        ObserverIndex { root: resolve(runs_root), freshness: Mutex::new(HashMap::new()) }
    }

    pub fn run(&self, name: &str) -> Option<PathBuf> {
        if !run_name_ok(name) {
            return None;
        }
        let path = self.root.join(name);
        if !path.is_dir() || !inside(&path, &self.root) {
            return None;
        }
        let manifest = path.join("manifest.json");
        if !manifest.is_file() || !inside(&manifest, &path) {
            return None;
        }
        Some(path)
    }

    pub fn runs(&self, limit: usize) -> Py<Vec<Value>> {
        let Ok(children) = std::fs::read_dir(&self.root) else { return Ok(Vec::new()) };
        let mut entries: Vec<(i128, String, bool)> = Vec::new();
        for child in children.flatten() {
            let path = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            if !path.is_dir() || !run_name_ok(&name) || !inside(&path, &self.root) {
                continue;
            }
            let manifest = path.join("manifest.json");
            if !manifest.is_file() || !inside(&manifest, &path) {
                continue;
            }
            let status = path.join("status.json");
            let stamp = if status.is_file() { mtime_ns(&status) } else { mtime_ns(&manifest) }
                .ok_or_else(|| Exception::new("OSError", "stat failed"))?;
            let metadata = py::or_empty(&json_file(&manifest).unwrap_or(Value::Null));
            let synthetic = py::is_true(dict_get(&metadata, "synthetic")?);
            entries.push((stamp, name, synthetic));
        }
        entries.sort_by(|a, b| b.cmp(a));
        Ok(entries.into_iter().take(limit).map(|(stamp, name, synthetic)| json!({
            "name": name, "synthetic": synthetic, "modified_utc": utc_isoformat_from(stamp as f64 / 1e9)})).collect())
    }

    pub fn status_age(&self, path: &Path) -> Option<f64> {
        let stamp = mtime_ns(path)?;
        let key = path.to_string_lossy().into_owned();
        let now = clock::monotonic();
        let mut freshness = self.freshness.lock().unwrap_or_else(|e| e.into_inner());
        match freshness.get(&key) {
            Some(&(seen, at, age)) if seen == stamp => Some(age + now - at),
            _ => {
                let age = (time_now() - stamp as f64 / 1e9).max(0.);
                freshness.insert(key, (stamp, now, age));
                Some(age)
            }
        }
    }

    pub fn image_path(run: &Path, relative: &Value) -> Option<PathBuf> {
        let relative = relative.as_str().filter(|r| !r.contains('\\'))?;
        let parts = posix_parts(relative);
        if parts.len() != 2 || !["frames", "failed-recognition"].contains(&parts[0]) || !image_name_ok(parts[1]) {
            return None;
        }
        let folder = run.join(parts[0]);
        let path = folder.join(parts[1]);
        (inside(&folder, run) && path.is_file() && inside(&path, &folder)).then_some(path)
    }

    pub fn sidecar_path(run: &Path, relative: &Value) -> Option<PathBuf> {
        let relative = relative.as_str().filter(|r| !r.contains('\\'))?;
        let parts = posix_parts(relative);
        if parts.len() != 2 || parts[0] != "failed-recognition" || !numbered_name_ok(parts[1], ".json") {
            return None;
        }
        let folder = run.join(parts[0]);
        let path = folder.join(parts[1]);
        (inside(&folder, run) && path.is_file() && inside(&path, &folder)).then_some(path)
    }

    fn images(run: &Path, folder: &str) -> Vec<String> {
        let directory = run.join(folder);
        if !directory.is_dir() || !inside(&directory, run) {
            return Vec::new();
        }
        let Ok(children) = std::fs::read_dir(&directory) else { return Vec::new() };
        let mut names: Vec<String> = children.flatten().filter_map(|child| {
            let name = child.file_name().to_string_lossy().into_owned();
            (child.path().is_file() && image_name_ok(&name) && inside(&child.path(), &directory)).then_some(name)
        }).collect();
        names.sort();
        names
    }

    fn read_inside(path: &Path, run: &Path) -> Option<Value> {
        if inside(path, run) { json_file(path) } else { None }
    }

    pub fn detail(&self, name: Option<&str>) -> Py<Option<Value>> {
        let choices = self.runs(60)?;
        let selected = match name.filter(|n| !n.is_empty()) {
            Some(name) => name.to_string(),
            None => match choices.iter().find(|c| c["synthetic"] == json!(false)) {
                Some(choice) => choice["name"].as_str().unwrap_or_default().to_string(),
                None => return Ok(None),
            },
        };
        let Some(run) = self.run(&selected) else { return Ok(None) };
        let status_path = run.join("status.json");
        let manifest_path = run.join("manifest.json");
        let manifest = Self::read_inside(&manifest_path, &run);
        let status = Self::read_inside(&status_path, &run);
        let mut report_path = run.join("report.json");
        let mut report = Self::read_inside(&report_path, &run);
        if report.is_none() {
            report_path = run.join("diagnostics-report.json");
            report = Self::read_inside(&report_path, &run);
        }
        let manifest = py::or_empty(&manifest.unwrap_or(Value::Null));
        let status = py::or_empty(&status.unwrap_or(Value::Null));
        let age = if inside(&status_path, &run) { self.status_age(&status_path) } else { None };
        let finalized = report.is_some() || dict_get(&status, "lifecycle")? == &json!("finalized");
        let worker_running = py::is_true(dict_get(&py::or_empty(dict_get(&status, "worker")?), "running")?);
        let lifecycle = if finalized { "finalized" } else if age.is_none_or(|a| a > 3.) { "stale" }
            else if worker_running { "live" } else { "stopped_unfinalized" };
        let current = Self::images(&run, "frames");
        let failures = Self::images(&run, "failed-recognition");
        let retained = py::or_empty(dict_get(&status, "last_retained_frame")?);
        let retained_path = if retained.is_object() { retained["path"].clone() } else { Value::Null };
        let latest_image = if Self::image_path(&run, &retained_path).is_some() { retained_path }
            else { current.last().map_or(Value::Null, |name| json!(format!("frames/{name}"))) };
        let report_or_empty = py::or_empty(report.as_ref().unwrap_or(&Value::Null));
        let mut first_failure = Value::Null;
        let mut result = dict_get(&report_or_empty, "result")?.clone();
        if !truthy(&result) {
            result = dict_get(&status, "result")?.clone();
        }
        let result = py::or_empty(&result);
        let first_rejection = py::or_empty(dict_get(&result, "first_rejection")?);
        if let Value::Object(rejection) = &first_rejection {
            let image = rejection.get("image_reference").cloned().unwrap_or(Value::Null);
            let sidecar = rejection.get("sidecar_reference").cloned().unwrap_or(Value::Null);
            if Self::image_path(&run, &image).is_some() {
                let mut reasons = Map::new();
                for (key, value) in items(&py::or_empty(rejection.get("fields").unwrap_or(&Value::Null)))? {
                    if let Value::Object(field) = value
                        && let Some(reason) = field.get("reason").filter(|r| truthy(r)) {
                        reasons.insert(key.clone(), reason.clone());
                    }
                }
                let sidecar = if Self::sidecar_path(&run, &sidecar).is_some() { sidecar } else { Value::Null };
                first_failure = json!({"image": image, "sidecar": sidecar, "recognition_failures": {},
                    "field_reasons": reasons, "read_error": rejection.get("read_error").cloned().unwrap_or(Value::Null),
                    "observation_sequence": rejection.get("observation_sequence").cloned().unwrap_or(Value::Null)});
            }
        }
        if first_failure.is_null() && let Some(first) = failures.first() {
            let folder = run.join("failed-recognition");
            let sidecar_name = first.replace(".png", ".json");
            let sidecar_path = folder.join(&sidecar_name);
            let confined = inside(&folder, &run) && inside(&sidecar_path, &folder);
            let sidecar = py::or_empty(&(if confined { json_file(&sidecar_path) } else { None }).unwrap_or(Value::Null));
            let fields = py::or_empty(dict_get(&py::or_empty(dict_get(&sidecar, "snapshot")?), "fields")?);
            let mut reasons = Map::new();
            for (key, value) in items(&fields)? {
                if let Value::Object(field) = value && field.get("valid") == Some(&json!(false)) {
                    reasons.insert(key.clone(), field.get("reason").cloned().unwrap_or(Value::Null));
                }
            }
            let sidecar_reference = if sidecar_path.is_file() && confined {
                json!(format!("failed-recognition/{sidecar_name}"))
            } else {
                Value::Null
            };
            first_failure = json!({"image": format!("failed-recognition/{first}"), "sidecar": sidecar_reference,
                "recognition_failures": py::or_empty(dict_get(&sidecar, "recognition_failures")?),
                "field_reasons": reasons});
        }
        let final_report = report_or_empty;
        let present = report.is_some();
        Ok(Some(json!({"run": selected, "run_path": run.to_string_lossy(), "lifecycle": lifecycle,
            "status_age_seconds": age.map_or(Value::Null, |a| pyjson::float(pyjson::round_to(a, 2))),
            "server_monotonic": pyjson::float(clock::monotonic()),
            "server_utc": utc_now_isoformat(),
            "status": status, "manifest": manifest,
            "report": {"present": present, "lifecycle": dict_get(&final_report, "lifecycle")?,
                "result": result_summary(dict_get(&final_report, "result")?),
                "path": if present { json!(report_path.to_string_lossy()) } else { Value::Null },
                "complete_diagnostics": dict_get(&final_report, "complete_diagnostics")?,
                "shutdown": dict_get(&final_report, "shutdown")?, "error": dict_get(&final_report, "error")?},
            "latest_image": latest_image, "first_failure": first_failure})))
    }
}

// ---------------------------------------------------------------- MiningSelection

/// The resources Auto-mine takes: one state for the panel, the CLI, a start request without
/// resources and the run itself. It lives in memory, one per file (`at`); the file only keeps
/// it across restarts.
pub struct MiningSelection {
    pub path: PathBuf,
    chosen: Mutex<Vec<String>>,
}

impl MiningSelection {
    pub const RESOURCES: [&'static str; 3] = ["Tylium", "Water", "Titanium"];

    /// The one selection kept in `path`.
    pub fn at(path: &Path) -> Arc<MiningSelection> {
        static SHARED: OnceLock<Mutex<HashMap<String, Arc<MiningSelection>>>> = OnceLock::new();
        let key = resolve(path).to_string_lossy().into_owned();
        let mut shared = SHARED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        shared.entry(key).or_insert_with(|| Arc::new(MiningSelection::new(path))).clone()
    }

    pub fn new(path: &Path) -> Self {
        let saved = read_json_text(path);
        let chosen: Vec<String> = Self::RESOURCES.iter()
            .filter(|name| saved.as_ref().and_then(Value::as_array).is_some_and(|list| list.contains(&json!(name))))
            .map(|s| s.to_string()).collect();
        let chosen = if chosen.is_empty() { Self::RESOURCES.iter().map(|s| s.to_string()).collect() } else { chosen };
        MiningSelection { path: path.to_path_buf(), chosen: Mutex::new(chosen) }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<String>> {
        self.chosen.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Vec<String> {
        self.lock().clone()
    }

    /// Take `resources` (a non-empty list of resource names) and store it; false when invalid.
    pub fn set(&self, resources: &Value) -> bool {
        let Some(list) = resources.as_array().filter(|l| !l.is_empty()) else { return false };
        if list.iter().any(|name| !name.as_str().is_some_and(|n| Self::RESOURCES.contains(&n))) {
            return false;
        }
        let chosen: Vec<String> = Self::RESOURCES.iter().filter(|name| list.contains(&json!(name))).map(|s| s.to_string()).collect();
        let mut current = self.lock();
        *current = chosen.clone();
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&self.path, pyjson::dumps(&json!(chosen), pyjson::DEFAULT).unwrap());
        true
    }
}

// ---------------------------------------------------------------- the server

/// What `make_server` takes besides the runs root and the port.
#[derive(Default)]
pub struct Adapters {
    pub mode_controller: Option<Arc<dyn ModeController>>,
    pub action_adapter: Option<Arc<dyn ActionAdapter>>,
    pub startup_adapter: Option<Arc<dyn StartupAdapter>>,
    pub observation_adapter: Option<Arc<dyn ObservationAdapter>>,
    pub dock_adapter: Option<Arc<dyn DockAdapter>>,
    pub tailnet: Option<TailnetAccess>,
}

/// The dashboard's state and its request handling (Python's `make_server` closure).
pub struct Observer {
    pub index: ObserverIndex,
    pub npc_demo: NpcFarmDemo,
    actions: Arc<dyn ActionAdapter>,
    observations: Arc<dyn ObservationAdapter>,
    controller: Arc<dyn ModeController>,
    startup: Arc<dyn StartupAdapter>,
    dock: Option<Arc<dyn DockAdapter>>,
    actions_lock: Mutex<()>,
    pub mining: Arc<MiningSelection>,
    pub repair: RepairSetting,
    pub restock: RestockSetting,
    /// The panel's Switch: stop, change ship, start.
    pub activity: ActivitySwitch,
    tailnet: Option<TailnetAccess>,
    port: u16,
}

/// The bound dashboard server.
pub struct DashboardServer {
    server: Server,
    pub observer: Arc<Observer>,
}

impl DashboardServer {
    pub fn server_port(&self) -> u16 {
        self.server.port()
    }

    /// What ends `serve_forever` (Python's `server.shutdown()`).
    pub fn shutdown_handle(&self) -> http::Shutdown {
        self.server.shutdown_handle()
    }

    /// Serve until shut down, one thread per connection; then close the listener and end the
    /// offline NPC rehearsal (Python's `server_close`).
    pub fn serve_forever(self) {
        let observer = self.observer;
        let handler = observer.clone();
        self.server.serve(&["GET", "POST"], Arc::new(move |request: &mut Request, responder: &mut Responder| {
            handler.handle(request, responder);
        }));
        observer.close();
    }
}

/// Bind 127.0.0.1:`port` (exclusively) and set up the dashboard over `runs_root`.
pub fn make_server(runs_root: &Path, port: u16, adapters: Adapters) -> std::io::Result<DashboardServer> {
    let server = Server::bind(port)?;
    let port = server.port();
    let actions: Arc<dyn ActionAdapter> = adapters.action_adapter.unwrap_or_else(|| Arc::new(UnattachedManualActions));
    let observations: Arc<dyn ObservationAdapter> = match adapters.observation_adapter {
        Some(observations) => observations,
        None => actions.clone(),
    };
    let controller = adapters.mode_controller
        .unwrap_or_else(|| Arc::new(UnattachedModeController::new(Some(actions.clone()))));
    let startup: Arc<dyn StartupAdapter> = match adapters.startup_adapter {
        Some(startup) => startup,
        None if actions.has_stop_everything() => Arc::new(AttachedSessionStartup::new(actions.clone())),
        None => Arc::new(UnattachedStartup),
    };
    let repair = RepairSetting::new(runs_root.join(auto_repair::SETTING_FILE));
    // On at every app start, whatever an earlier session left (the user: "let it always be on
    // when we start the app"); live, a switch left off let the hull fall below half in Hatir.
    repair.set(&json!(true));
    let restock = RestockSetting::new(runs_root.join(ammo_restock::SETTING_FILE));
    // The user (2026-12-22): "Always recharge rocket ammo", the Tylium it costs does not matter.
    restock.set(&json!(true));
    let observer = Observer {
        index: ObserverIndex::new(runs_root),
        npc_demo: NpcFarmDemo::new(),
        actions, observations, controller, startup,
        dock: adapters.dock_adapter,
        actions_lock: Mutex::new(()),
        mining: MiningSelection::at(&runs_root.join("mining-resources.json")),
        repair,
        restock,
        tailnet: adapters.tailnet,
        activity: ActivitySwitch::new(Arc::new(move || Arc::new(Wingman::new(Some(port))) as Arc<dyn Client>)),
        port,
    };
    Ok(DashboardServer { server, observer: Arc::new(observer) })
}

/// The handler answered and the request is done; `Err` is an exception Python's handler
/// would not catch (the connection closes without a response).
type Handled = Py<()>;

fn send(responder: &mut Responder, code: u16, body: &[u8], mime: &str) -> Handled {
    responder.send(code, &[("Content-Type", mime.to_string()), ("Content-Length", body.len().to_string()),
        ("Cache-Control", "no-store".into()), ("X-Content-Type-Options", "nosniff".into()),
        ("Cross-Origin-Resource-Policy", "same-origin".into()), ("X-Frame-Options", "DENY".into()),
        ("Referrer-Policy", "no-referrer".into()), ("Content-Security-Policy", CSP.into())], body).map_err(os_error)
}

fn send_json(responder: &mut Responder, code: u16, payload: &Value) -> Handled {
    let body = pyjson::api_bytes(payload).map_err(|e| Exception::value(e.to_string()))?;
    send(responder, code, &body, "application/json; charset=utf-8")
}

fn error_json(responder: &mut Responder, code: u16, error: &str) -> Handled {
    send_json(responder, code, &json!({"error": error}))
}

fn cause_json(responder: &mut Responder, code: u16, error: &str, exc: &Exception) -> Handled {
    send_json(responder, code, &json!({"error": error, "cause": exc.kind}))
}

fn first<'a>(query: &'a indexmap::IndexMap<String, Vec<String>>, name: &str) -> Option<&'a str> {
    query.get(name).and_then(|values| values.first()).map(String::as_str)
}

impl Observer {
    pub fn server_port(&self) -> u16 {
        self.port
    }

    fn lock_actions(&self) -> MutexGuard<'_, ()> {
        self.actions_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Python's `server_close`: end the offline NPC rehearsal.
    pub fn close(&self) {
        self.npc_demo.close();
    }

    pub fn mode_snapshot(&self) -> Py<Value> {
        let state = self.controller.snapshot()?;
        if dict_get(&state, "actual_mode")? != &json!("manual") {
            return Ok(state);
        }
        let routine = self.actions.actions_snapshot()?;
        let mut state = mapping(state)?;
        state.insert("app_control_enabled".into(), json!(py::is_true(dict_get(&routine, "app_control_enabled")?)));
        state.insert("decisions_enabled".into(), json!(false));
        state.insert("mission_decisions_owner".into(), json!("human"));
        state.insert("routine_decisions_enabled".into(), json!(py::is_true(dict_get(&routine, "routine_decisions_enabled")?)));
        state.insert("routine_ownership".into(), dict_get(&routine, "ownership")?.clone());
        Ok(Value::Object(state))
    }

    pub fn action_status(&self) -> Py<Value> {
        let mut state = mapping(self.actions.actions_snapshot()?)?;
        state.insert("mining_resources".into(), json!(self.mining.get()));
        state.insert("auto_repair".into(), json!(self.repair.get()));
        state.insert("ammo_restock".into(), json!(self.restock.get()));
        let mode = self.controller.snapshot()?;
        if let Some(Value::Object(artifacts)) = state.get("action_artifacts")
            && let Some(Value::String(directory)) = artifacts.get("directory") {
            let name = Path::new(directory).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(run) = self.index.run(&name)
                && path_key(&resolve(Path::new(directory))) == path_key(&run) {
                let mut artifacts = artifacts.clone();
                artifacts.insert("run".into(), json!(name));
                state.insert("action_artifacts".into(), Value::Object(artifacts));
            }
        }
        state.insert("actual_mode".into(), match dict_get(&mode, "actual_mode")? {
            Value::Null if mode.get("actual_mode").is_none() => json!("unknown"),
            value => value.clone(),
        });
        state.insert("mode_pending".into(), json!(py::is_true(dict_get(&mode, "pending")?)));
        state.insert("mode_reason".into(), dict_get(&mode, "reason")?.clone());
        state.insert("server_monotonic".into(), pyjson::float(clock::monotonic()));
        Ok(Value::Object(state))
    }

    pub fn startup_status(&self) -> Py<Value> {
        let state = self.startup.startup_snapshot()?;
        if !state.is_object() {
            return Err(Exception::value("invalid_startup_snapshot"));
        }
        Ok(state)
    }

    fn stop_everything(&self, source: &str) -> Py<Value> {
        self.activity.stop();
        self.actions.stop_everything(source)
            .unwrap_or_else(|| Ok(json!({"accepted": false, "reason": "stop_everything_unavailable"})))
    }

    /// F8: Stop everything, on the same mutation boundary as the dashboard's request.
    pub fn hotkey_stop_everything(&self) -> Py<Value> {
        let _guard = self.lock_actions();
        self.stop_everything("stop everything (F8)")
    }

    pub fn observation_status(&self) -> Py<(u16, Value)> {
        let started = clock::monotonic();
        let mut sources: HashMap<&str, Value> = HashMap::new();
        let mut errors = Map::new();
        let mut actions_at = None;
        for name in ["startup", "mode", "actions"] {
            let state = match name {
                "startup" => self.startup_status(),
                "mode" => self.controller.snapshot(),
                _ => {
                    actions_at = Some(Num::Float(clock::monotonic()));
                    self.actions.actions_snapshot()
                }
            }.and_then(|state| if state.is_object() { Ok(state) } else { Err(Exception::value("invalid_status_snapshot")) });
            match state {
                Ok(state) => {
                    sources.insert(name, state);
                }
                Err(exc) => {
                    errors.insert(name.into(), json!({"error": format!("{name}_status_unavailable"), "cause": exc.kind}));
                }
            }
        }
        let source = |name: &str| sources.get(name).cloned().unwrap_or(Value::Null);
        let mut payload = observation_snapshot(&source("startup"), &source("mode"), &source("actions"),
            Num::Float(clock::monotonic()), Num::Float(started), actions_at, Some(&errors));
        if let Some(state) = self.observations.game_state_snapshot() {
            let view = state.and_then(|state| Ok(json!({"ship": item(&state, "ship")?,
                "observation": item(&state, "observation")?, "source": item(&state, "source")?})));
            match view {
                Ok(view) => set_item(&mut payload, "game_state", view)?,
                Err(exc) => {
                    let ship = game_state_view(None, clock::monotonic())["ship"].clone();
                    set_item(&mut payload, "game_state", json!({"ship": ship}))?;
                    errors.insert("game_state".into(), json!({"error": "game_state_unavailable", "cause": exc.kind}));
                    set_item(&mut payload, "source_errors", Value::Object(errors.clone()))?;
                }
            }
        }
        Ok((if errors.is_empty() { 200 } else { 503 }, payload))
    }

    /// One request, as Python's `do_GET`/`do_POST`.
    pub fn handle(&self, request: &mut Request, responder: &mut Responder) {
        let _ = match request.command.as_str() {
            "GET" => self.do_get(request, responder),
            _ => self.do_post(request, responder),
        };
    }

    fn request_origin(&self, request: &Request, responder: &mut Responder) -> Py<Option<String>> {
        let local_host = format!("127.0.0.1:{}", self.port);
        let hosts = request.header_all("Host");
        let forwarded_host = request.header_all("X-Forwarded-Host");
        let forwarded_proto = request.header_all("X-Forwarded-Proto");
        let login = request.header_all("Tailscale-User-Login");
        let only = |values: &Option<Vec<&str>>, expected: &str| values.as_ref().is_some_and(|v| v.len() == 1 && v[0] == expected);
        if forwarded_host.is_none() && forwarded_proto.is_none() && login.is_none() {
            if only(&hosts, &local_host) {
                return Ok(Some(format!("http://{local_host}")));
            }
            error_json(responder, 403, "invalid_local_host")?;
            return Ok(None);
        }
        if let Some(tailnet) = &self.tailnet
            && (only(&hosts, &local_host) || only(&hosts, tailnet.host()))
            && only(&forwarded_host, tailnet.host()) && only(&forwarded_proto, "https") && only(&login, &tailnet.login) {
            return Ok(Some(tailnet.origin.clone()));
        }
        error_json(responder, 403, "tailnet_access_denied")?;
        Ok(None)
    }

    fn allows_fetch(&self, request: &Request, responder: &mut Responder, phone_page: bool) -> Py<bool> {
        if request.header("Sec-Fetch-Site") != Some("cross-site") {
            return Ok(true);
        }
        // Opening a link to the phone panel is a top-level document navigation.
        if phone_page && request.header("Sec-Fetch-Mode") == Some("navigate") && request.header("Sec-Fetch-Dest") == Some("document") {
            return Ok(true);
        }
        error_json(responder, 403, "cross_site_request_rejected")?;
        Ok(false)
    }

    fn do_get(&self, request: &mut Request, responder: &mut Responder) -> Handled {
        let Some(origin) = self.request_origin(request, responder)? else { return Ok(()) };
        let remote = origin.starts_with("https://");
        let (path, raw_query) = http::urlsplit(&request.path)?;
        let path = path.as_str();
        if !self.allows_fetch(request, responder, remote && ["/", "/dock", "/dashboard"].contains(&path))? {
            return Ok(());
        }
        let query = http::parse_qs(&raw_query);
        let page = |path: PathBuf| std::fs::read(path).map_err(os_error);
        if path == if remote { "/dashboard" } else { "/" } {
            return send(responder, 200, &page(html_path())?, "text/html; charset=utf-8");
        }
        if path == "/dock" || (remote && path == "/") {
            return send(responder, 200, &page(dock_html_path())?, "text/html; charset=utf-8");
        }
        match path {
            "/api/dock" => {
                if remote {
                    return error_json(responder, 403, "desktop_hotkeys_only");
                }
                if !query.is_empty() {
                    return error_json(responder, 400, "dock_state_does_not_accept_query_parameters");
                }
                match self.dock.as_ref().and_then(|dock| dock.dock_snapshot()) {
                    Some(snapshot) => send_json(responder, 200, &snapshot?),
                    None => error_json(responder, 503, "side_panel_not_attached"),
                }
            }
            "/npc-farm.js" => send(responder, 200, &page(asset_dir().join("npc-farm.js"))?, "text/javascript; charset=utf-8"),
            "/api/live-frame" => {
                if !query.is_empty() {
                    return error_json(responder, 400, "live_frame_does_not_accept_query_parameters");
                }
                let payload = match self.actions.live_frame_snapshot() {
                    Some(Ok(payload)) => payload,
                    Some(Err(exc)) => return cause_json(responder, 503, "live_frame_status_unavailable", &exc),
                    None => json!({"available": false, "identity": null, "version": null, "image_url": null,
                        "status": "waiting", "fresh": false, "connected": false,
                        "reason": "native_live_frame_provider_unavailable", "acquired_at": null,
                        "age_seconds": null, "frame_size": null}),
                };
                send_json(responder, 200, &payload)
            }
            "/api/live-image" => {
                let identity = first(&query, "identity").unwrap_or_default();
                let version = first(&query, "version").unwrap_or_default();
                let valid = query.len() == 2 && query.contains_key("identity") && query.contains_key("version")
                    && query.values().all(|v| v.len() == 1)
                    && identity.len() == 32 && identity.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && (1..=16).contains(&version.len()) && version.bytes().all(|b| b.is_ascii_digit()) && !version.starts_with('0');
                if !valid {
                    return error_json(responder, 400, "live_image_identity_and_version_required");
                }
                match self.actions.live_frame_image(identity, version.parse().unwrap()) {
                    None => error_json(responder, 404, "live_image_unavailable"),
                    Some(Err(ImageFailure::Live(exc))) => error_json(responder, exc.code, &exc.reason),
                    Some(Err(ImageFailure::Other(exc))) => cause_json(responder, 503, "live_image_unavailable", &exc),
                    Some(Ok((data, mime))) => send(responder, 200, &data, &mime),
                }
            }
            "/api/game-state" => {
                if !raw_query.is_empty() {
                    return error_json(responder, 400, "game_state_does_not_accept_query_parameters");
                }
                match self.observations.game_state_snapshot() {
                    None => error_json(responder, 503, "game_observation_not_attached"),
                    Some(state) => match state.and_then(|state| send_json(responder, 200, &state)) {
                        Ok(()) => Ok(()),
                        Err(exc) => cause_json(responder, 503, "game_state_unavailable", &exc),
                    },
                }
            }
            "/api/today" => match self.startup.today_snapshot() {
                None => error_json(responder, 503, "today_unavailable"),
                Some(today) => send_json(responder, 200, &today?),
            },
            "/api/features" => match self.startup.features_snapshot() {
                None => error_json(responder, 503, "features_not_attached"),
                Some(features) => send_json(responder, 200, &features?),
            },
            "/api/npc-farm" => {
                if !raw_query.is_empty() {
                    return error_json(responder, 400, "npc_state_does_not_accept_query_parameters");
                }
                send_json(responder, 200, &self.npc_demo.snapshot())
            }
            "/api/observation" | "/api/observation/schema" => {
                if !query.is_empty() {
                    return error_json(responder, 400, "live_observation_does_not_accept_query_parameters");
                }
                if path.ends_with("/schema") {
                    return send_json(responder, 200, observation_schema());
                }
                let (code, payload) = self.observation_status()?;
                send_json(responder, code, &payload)
            }
            "/api/runs" => send_json(responder, 200, &json!({"runs": self.index.runs(60)?,
                                                             "runs_root": self.index.root.to_string_lossy()})),
            "/api/control-mode" => match self.mode_snapshot() {
                Ok(payload) => send_json(responder, 200, &payload),
                Err(exc) => cause_json(responder, 503, "mode_status_unavailable", &exc),
            },
            "/api/mining-resources" => send_json(responder, 200, &json!({"resources": self.mining.get()})),
            "/api/activity" => send_json(responder, 200, &Value::Object(self.activity.snapshot())),
            "/api/auto-repair" => send_json(responder, 200, &json!({"enabled": self.repair.get()})),
            "/api/ammo-restock" => send_json(responder, 200, &json!({"enabled": self.restock.get()})),
            "/api/manual-actions" => match self.action_status() {
                Ok(payload) => send_json(responder, 200, &payload),
                Err(exc) => cause_json(responder, 503, "action_status_unavailable", &exc),
            },
            "/api/startup" => match self.startup_status() {
                Ok(payload) => send_json(responder, 200, &payload),
                Err(exc) => cause_json(responder, 503, "startup_status_unavailable", &exc),
            },
            "/api/status" => match self.index.detail(first(&query, "run"))? {
                Some(detail) => send_json(responder, 200, &detail),
                None => error_json(responder, 404, "run_not_found"),
            },
            "/api/image" => {
                let run = first(&query, "run").filter(|n| !n.is_empty()).and_then(|name| self.index.run(name));
                let relative = first(&query, "path").map_or(Value::Null, |p| json!(p));
                let Some(image) = run.and_then(|run| ObserverIndex::image_path(&run, &relative)) else {
                    return error_json(responder, 404, "image_not_found");
                };
                match std::fs::metadata(&image) {
                    Ok(meta) if meta.len() > 16 * 1024 * 1024 => return error_json(responder, 413, "image_too_large"),
                    Ok(_) => {}
                    Err(_) => return error_json(responder, 404, "image_not_found"),
                }
                match std::fs::read(&image) {
                    Ok(data) => send(responder, 200, &data, "image/png"),
                    Err(_) => error_json(responder, 404, "image_not_found"),
                }
            }
            "/api/sidecar" => {
                let run = first(&query, "run").filter(|n| !n.is_empty()).and_then(|name| self.index.run(name));
                let relative = first(&query, "path").map_or(Value::Null, |p| json!(p));
                match run.and_then(|run| ObserverIndex::sidecar_path(&run, &relative)).and_then(|path| json_file(&path)) {
                    Some(payload) => send_json(responder, 200, &payload),
                    None => error_json(responder, 404, "sidecar_not_found"),
                }
            }
            _ => error_json(responder, 404, "not_found"),
        }
    }

    fn do_post(&self, request: &mut Request, responder: &mut Responder) -> Handled {
        let Some(origin) = self.request_origin(request, responder)? else { return Ok(()) };
        if !self.allows_fetch(request, responder, false)? {
            return Ok(());
        }
        if !request.header_all("Origin").is_some_and(|values| values.len() == 1 && values[0] == origin) {
            return error_json(responder, 403, "invalid_origin");
        }
        let (path, _) = http::urlsplit(&request.path)?;
        if path == "/api/dock" && origin.starts_with("https://") {
            return error_json(responder, 403, "desktop_hotkeys_only");
        }
        if !POST_PATHS.contains(&path.as_str()) {
            return error_json(responder, 404, "not_found");
        }
        if request.header("Content-Type") != Some("application/json") {
            return error_json(responder, 415, "json_required");
        }
        let limit = if path == "/api/manual-actions" { 4096 } else { 1024 };
        let Some(size) = py_int(request.header("Content-Length").unwrap_or("")).filter(|size| (1..=limit).contains(size)) else {
            return error_json(responder, 400, "invalid_mode_request");
        };
        let body = request.read_body(size as usize).map_err(os_error)?;
        let Some(data) = py_loads(&body) else { return error_json(responder, 400, "invalid_mode_request") };
        let decision = match self.post_route(&path, data, responder) {
            Ok(Some(decision)) => decision,
            Ok(None) => return Ok(()),
            Err(exc) => return cause_json(responder, 503, "action_adapter_unavailable", &exc),
        };
        let code = if truthy(item(&decision, "accepted")?) { 200 }
            else if truthy(dict_get(item(&decision, "state")?, "pending")?) { 202 } else { 409 };
        send_json(responder, code, &decision)
    }

    /// The body of Python's `try:` in `do_POST`: a decision to send, `None` when a response was
    /// already sent, or the exception the `except` turns into `action_adapter_unavailable`.
    fn post_route(&self, path: &str, data: Value, responder: &mut Responder) -> Py<Option<Value>> {
        let refuse = |responder: &mut Responder, code: u16, error: &str| error_json(responder, code, error).map(|()| None);
        let object = data.as_object();
        let only = |keys: &[&str]| object.is_some_and(|d| d.len() == keys.len() && keys.iter().all(|k| d.contains_key(*k)));
        match path {
            "/api/activity" if data == json!({"day": true}) => {
                let started = crate::activities::day_plan(&crate::activities::day_file())
                    .map_or_else(|why| crate::activities::refusal(&why), |day| self.activity.begin_day(day));
                send_json(responder, 200, &Value::Object(started))?;
                Ok(None)
            }
            "/api/activity" => {
                let valid = object.is_some_and(|d| d.len() == 1 && d.keys().all(|k| k == "activity" || k == "sector")
                    && d.values().all(Value::is_string));
                if !valid {
                    return refuse(responder, 400, "invalid_activity");
                }
                let text = |key: &str| data.get(key).and_then(Value::as_str);
                send_json(responder, 200, &Value::Object(self.activity.begin(text("activity"), text("sector"))))?;
                Ok(None)
            }
            "/api/auto-repair" => {
                if !only(&["enabled"]) || !self.repair.set(&data["enabled"]) {
                    return refuse(responder, 400, "invalid_auto_repair");
                }
                send_json(responder, 200, &json!({"accepted": true, "enabled": self.repair.get()}))?;
                Ok(None)
            }
            "/api/ammo-restock" => {
                if !only(&["enabled"]) || !self.restock.set(&data["enabled"]) {
                    return refuse(responder, 400, "invalid_ammo_restock");
                }
                send_json(responder, 200, &json!({"accepted": true, "enabled": self.restock.get()}))?;
                Ok(None)
            }
            "/api/mining-resources" => {
                if !only(&["resources"]) || !self.mining.set(&data["resources"]) {
                    return refuse(responder, 400, "invalid_mining_resources");
                }
                send_json(responder, 200, &json!({"accepted": true, "resources": self.mining.get()}))?;
                Ok(None)
            }
            "/api/npc-farm" => Ok(Some(self.npc_demo.command(&data))),
            "/api/dock" => {
                let valid = only(&["action", "sequence"]) && data["action"] == json!("claim_hotkey")
                    && (data["sequence"].is_i64() || data["sequence"].is_u64());
                if !valid {
                    return refuse(responder, 400, "invalid_dock_request");
                }
                match self.dock.as_ref().and_then(|dock| dock.claim_hotkey(&data["sequence"])) {
                    None => refuse(responder, 503, "side_panel_not_attached"),
                    Some(claim) => {
                        let mut decision = mapping(claim?)?;
                        decision.insert("state".into(), json!({}));
                        Ok(Some(Value::Object(decision)))
                    }
                }
            }
            "/api/features" => {
                if !only(&["feature", "enabled"]) || data["feature"] != json!("mining") || !data["enabled"].is_boolean() {
                    return refuse(responder, 400, "invalid_feature_setting");
                }
                let decision = {
                    let _guard = self.lock_actions();
                    self.startup.set_feature("mining", data["enabled"] == json!(true))
                };
                match decision {
                    None => refuse(responder, 503, "features_not_attached"),
                    Some(decision) => Ok(Some(decision?)),
                }
            }
            "/api/control-mode" => {
                let mode = object.and_then(|d| d.get("mode")).and_then(Value::as_str);
                let Some(mode) = mode.filter(|m| ["manual", "autopilot"].contains(m)) else {
                    return refuse(responder, 400, "invalid_mode");
                };
                // Mode handover and routine admission must share the same mutation boundary
                // as Stop everything and Start/Cancel.
                let _guard = self.lock_actions();
                let mut decision = self.controller.request(mode)?;
                let state = self.mode_snapshot()?;
                set_item(&mut decision, "state", state)?;
                Ok(Some(decision))
            }
            "/api/startup" => self.post_startup(object, responder),
            "/api/manual-actions" => self.post_manual_action(object, responder),
            _ => refuse(responder, 404, "not_found"),
        }
    }

    fn post_startup(&self, data: Option<&Map<String, Value>>, responder: &mut Responder) -> Py<Option<Value>> {
        const ACTIONS: [&str; 6] = ["retry_connection", "stop_everything", "set_focus_handover", "fit_game_window",
                                    "stop_movement", "close_map"];
        let Some((data, action)) = data.and_then(|d| d.get("action").and_then(Value::as_str).filter(|a| ACTIONS.contains(a)).map(|a| (d, a))) else {
            error_json(responder, 400, "invalid_startup_action")?;
            return Ok(None);
        };
        if action == "set_focus_handover" && !data.get("enabled").is_some_and(Value::is_boolean) {
            error_json(responder, 400, "focus_preference_boolean_required")?;
            return Ok(None);
        }
        let _guard = self.lock_actions();
        let unavailable = |reason: &str| Ok(json!({"accepted": false, "reason": reason}));
        let mut decision = match action {
            "retry_connection" => self.startup.retry_connection(),
            "close_map" => self.actions.close_map().unwrap_or_else(|| unavailable("close_map_unavailable")),
            "stop_movement" => self.actions.stop_movement().unwrap_or_else(|| unavailable("stop_movement_unavailable")),
            "fit_game_window" => self.startup.fit_game_window().unwrap_or_else(|| unavailable("fit_game_window_unavailable")),
            "set_focus_handover" => self.startup.set_focus_handover(&data["enabled"]),
            _ => {
                // Where it came from ("stop everything (panel)", "(cli)") goes into a stopped run.
                let source = match data.get("source") {
                    Some(Value::String(source)) if !source.is_empty() =>
                        format!("stop everything ({})", source.chars().take(40).collect::<String>()),
                    _ => "stop everything".into(),
                };
                self.stop_everything(&source)
            }
        }?;
        let state = self.startup_status()?;
        set_item(&mut decision, "state", state)?;
        Ok(Some(decision))
    }

    fn post_manual_action(&self, data: Option<&Map<String, Value>>, responder: &mut Responder) -> Py<Option<Value>> {
        let valid = data.and_then(|d| {
            let action = d.get("action").and_then(Value::as_str).filter(|a| ["start", "stop"].contains(a))?;
            let routine = d.get("routine").and_then(Value::as_str).filter(|r| MANUAL_ROUTINES.contains(r))?;
            d.get("request").is_none_or(Value::is_object).then_some((d, action, routine))
        });
        let Some((data, action, name)) = valid else {
            error_json(responder, 400, "invalid_manual_action")?;
            return Ok(None);
        };
        let _guard = self.lock_actions();
        let current = self.action_status()?;
        let owner = dict_get(&py::or_empty(dict_get(&current, "ownership")?), "owner")?.clone();
        let routines = py::or_empty(dict_get(&current, "routines")?);
        let active: Vec<String> = items(&routines)?.iter()
            .filter(|(_, state)| state.is_object() && py::is_true(&state["active"]))
            .map(|(name, _)| name.clone()).collect();
        let routine = py::or_empty(dict_get(&routines, name)?);
        let refused = |reason: Value| Ok(Some(json!({"accepted": false, "reason": reason, "state": current.clone()})));
        if action == "start" {
            // Who asked ("panel switch", "phone", "F11", "cli"), so a run, or a refused start, can be traced to it.
            let source = data.get("source").and_then(Value::as_str).map(|s| s.chars().take(40).collect::<String>());
            crate::event_log::emit("controller", "start_requested", None, json!({"routine": name, "source": source}));
            if dict_get(&current, "actual_mode")? != &json!("manual") || truthy(dict_get(&current, "mode_pending")?) {
                return refused(json!("manual_mode_required"));
            }
            if !(owner.is_null() || owner == json!("none") || owner == json!("idle")) || !active.is_empty() {
                return refused(json!("input_owner_busy"));
            }
            if !(py::is_true(dict_get(&routine, "available")?) && py::is_true(dict_get(&routine, "ready")?)) {
                return refused(py::or(dict_get(&routine, "reason")?, json!("routine_not_ready")));
            }
            let mut request_body = data.get("request").and_then(Value::as_object).cloned().unwrap_or_default();
            if name == "auto_mine" {
                // One selection for every surface: a start's resources become the stored ones;
                // a start without them takes the stored ones.
                if let Some(resources) = request_body.get("resources")
                    && !self.mining.set(resources) {
                    error_json(responder, 400, "invalid_mining_resources")?;
                    return Ok(None);
                }
                request_body.insert("resources".into(), json!(self.mining.get()));
            }
            let mut decision = self.actions.start_action(name, Value::Object(request_body))?;
            let state = self.action_status()?;
            set_item(&mut decision, "state", state)?;
            return Ok(Some(decision));
        }
        if owner.as_str() != Some(name) && !active.iter().any(|a| a == name) {
            return refused(json!("routine_not_active"));
        }
        // Where the stop came from ("panel switch", "F9", "cli") goes into the run.
        let source = data.get("source").and_then(Value::as_str);
        let mut decision = self.actions.stop_action(name, source)?;
        let state = self.action_status()?;
        set_item(&mut decision, "state", state)?;
        Ok(Some(decision))
    }
}
