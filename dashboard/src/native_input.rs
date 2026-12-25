//! Opt-in Win32 SendInput consumer for one explicitly identified window (`native_input.py`).
//!
//! Requests, insertion into the Windows input stream, and observed receiver events
//! are separate evidence. SendInput cannot make foreground/geometry inspection and
//! injection atomic; the receiver must independently report what it received.
//! No activation, PostMessage input, keyboard hooks, or Win/meta keys are used.
//!
//! Deviations: the `_api` test seam is the `NativeApi` trait (its DPI context manager
//! is `dpi_enter`/`dpi_exit`); a native call that "raises" returns `Err(message)`;
//! `stop` returns `Err` where Python raised; Python's `type(x) is int` argument checks
//! are static types.

use crate::clock::monotonic;
use crate::input::{ActionRecord, Journal, RecordingInputBackend, Scalar, ValueError};
use crate::pyjson;
use crate::sync::Event;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long a program waits for the dispatcher's answer to one input. The dispatcher answers as
/// soon as Windows took the input or it was refused, so only a stuck dispatcher runs this out.
///
/// Live 2026-12-25 in Hatir: a freeze of about 2 s (the window capture stalled too) held a click
/// for 1.85 s; it was then injected, but the 1.5 s wait had already ended a good mining run.
pub const DELIVERY_SECONDS: f64 = 10.0;

pub const MAX_INPUT_SEQUENCE: u64 = 0xFFFFFF;
pub const KEYEVENTF_EXTENDEDKEY: u32 = 1;
pub const KEYEVENTF_KEYUP: u32 = 2;
pub const KEYEVENTF_SCANCODE: u32 = 8;
pub const MOUSEEVENTF_MOVE: u32 = 1;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const WHEEL_DELTA: i64 = 120;

/// (down, up) flags per button.
pub fn button_flags(button: &str) -> Option<(u32, u32)> {
    match button {
        "left" => Some((2, 4)),
        "right" => Some((8, 16)),
        "middle" => Some((32, 64)),
        _ => None,
    }
}

/// Virtual-key code per supported key name.
pub fn virtual_key(key: &str) -> Option<u16> {
    let bytes = key.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(bytes[0] as u16);
    }
    if let Some(number) = key.strip_prefix('F').and_then(|n| n.parse::<u16>().ok())
        && (1..=12).contains(&number) && key == format!("F{number}") {
        return Some(0x6F + number);
    }
    Some(match key {
        "Space" => 0x20, "Enter" => 0x0D, "Escape" => 0x1B, "Tab" => 9,
        "Backspace" => 8, "Delete" => 0x2E, "Insert" => 0x2D,
        "Home" => 0x24, "End" => 0x23, "PageUp" => 0x21, "PageDown" => 0x22,
        "Left" => 0x25, "Up" => 0x26, "Right" => 0x27, "Down" => 0x28,
        "Shift" => 0x10, "Control" => 0x11, "Alt" => 0x12,
        _ => return None,
    })
}

pub const MODIFIERS: [(i32, &str); 5] = [(0x10, "Shift"), (0x11, "Control"), (0x12, "Alt"), (0x5B, "Win"), (0x5C, "Win")];

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MOUSEINPUT {
    pub dx: i32,
    pub dy: i32,
    pub mouse_data: u32,
    pub dw_flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KEYBDINPUT {
    pub w_vk: u16,
    pub w_scan: u16,
    pub dw_flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HARDWAREINPUT {
    pub u_msg: u32,
    pub w_param_l: u16,
    pub w_param_h: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union InputPayload {
    pub mi: MOUSEINPUT,
    pub ki: KEYBDINPUT,
    pub hi: HARDWAREINPUT,
}

/// The Windows `INPUT` structure, laid out as the ABI requires (40 bytes on x64).
#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct INPUT {
    pub r#type: u32,
    pub payload: InputPayload,
}

impl INPUT {
    fn zeroed(kind: u32) -> INPUT {
        // SAFETY: every field of INPUT is a plain integer; all-zero is a valid value.
        let mut event: INPUT = unsafe { std::mem::zeroed() };
        event.r#type = kind;
        event
    }

    pub fn mi(&self) -> MOUSEINPUT {
        // SAFETY: plain-integer union; any bit pattern is a valid MOUSEINPUT.
        unsafe { self.payload.mi }
    }

    pub fn ki(&self) -> KEYBDINPUT {
        // SAFETY: plain-integer union; any bit pattern is a valid KEYBDINPUT.
        unsafe { self.payload.ki }
    }
}

impl std::fmt::Debug for INPUT {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.r#type == 1 { write!(f, "INPUT(key {:?})", self.ki()) } else { write!(f, "INPUT(mouse {:?})", self.mi()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowStatus {
    pub hwnd: isize,
    pub pid: u32,
    pub alive: bool,
    pub visible: bool,
    pub minimized: bool,
    pub client_size: (i32, i32),
    pub screen_origin: (i32, i32),
    pub foreground: isize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryRecord {
    pub request_sequence: Option<u64>,
    pub at: f64,
    pub kind: String,
    pub outcome: String,
    pub requested_count: i64,
    pub inserted_count: i64,
    pub extra_info: u64,
    pub reason: String,
    pub error_code: u32,
    pub evidence: String,
}

impl DeliveryRecord {
    /// `dataclasses.asdict(record)`.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("request_sequence".into(), json!(self.request_sequence));
        map.insert("at".into(), pyjson::float(self.at));
        map.insert("kind".into(), json!(self.kind));
        map.insert("outcome".into(), json!(self.outcome));
        map.insert("requested_count".into(), json!(self.requested_count));
        map.insert("inserted_count".into(), json!(self.inserted_count));
        map.insert("extra_info".into(), json!(self.extra_info));
        map.insert("reason".into(), json!(self.reason));
        map.insert("error_code".into(), json!(self.error_code));
        map.insert("evidence".into(), json!(self.evidence));
        Value::Object(map)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDispatchError(pub String);

impl std::fmt::Display for NativeDispatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NativeDispatchError {}

/// What a phased send inserted. `ContractWithheld` is Python's `_ContractWithheld`:
/// the delivery contract refused the press after the pointer move was inserted, a
/// refusal (reported as skipped_dependency), not a Windows failure. Live, a
/// recognition frame aged past its 2 s limit during the 80 ms pointer settle and the
/// withheld click was reported as a partial SendInput, which ended scan_field.
enum Sent {
    Count(i64),
    ContractWithheld,
}

/// A 32-bit marker with a 24-bit sequence; zero marks emergency releases.
///
/// The owned-window experiment retained full keyboard tags but only the low 32 bits
/// of mouse tags in GetMessageExtraInfo, so both kinds use a bounded 32-bit marker.
pub fn input_tag(sequence: u64) -> Result<u64, ValueError> {
    if sequence > MAX_INPUT_SEQUENCE {
        return Err(ValueError("input tag sequence must fit in 24 bits".into()));
    }
    Ok(0x42000000 | sequence)
}

fn tag_of(sequence: u64) -> u64 {
    input_tag(sequence).unwrap_or(0)
}

/// The native seam; tests replace it without desktop access.
pub trait NativeApi: Send + Sync {
    /// Enter the per-monitor-v2 thread DPI context; returns the previous context.
    fn dpi_enter(&self) -> Result<isize, String>;
    fn dpi_exit(&self, previous: isize);
    fn inspect(&self, hwnd: isize) -> Result<WindowStatus, String>;
    fn window_at(&self, point: (i32, i32)) -> (isize, u32);
    fn virtual_desktop(&self) -> (i32, i32, i32, i32);
    fn modifiers(&self) -> Vec<&'static str>;
    fn scan_code(&self, key: &str, hwnd: isize) -> Result<(u16, bool), String>;
    fn send(&self, events: &[INPUT]) -> Result<i64, String>;
    fn last_error(&self) -> u32;
}

#[cfg(windows)]
pub use win32::Win32Api;

#[cfg(windows)]
mod win32 {
    use super::*;
    use windows::Win32::Foundation::{GetLastError, HWND, POINT, RECT, SetLastError, WIN32_ERROR};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyboardLayout, MAP_VIRTUAL_KEY_TYPE, MapVirtualKeyExW, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId,
        IsIconic, IsWindow, IsWindowVisible, SYSTEM_METRICS_INDEX, WindowFromPoint,
    };

    fn hwnd(value: isize) -> HWND {
        HWND(value as *mut core::ffi::c_void)
    }

    /// The real user32 calls.
    pub struct Win32Api;

    impl Win32Api {
        pub fn new() -> Result<Self, NativeDispatchError> {
            if std::mem::size_of::<INPUT>() != std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>() {
                return Err(NativeDispatchError("INPUT structure size differs from Windows ABI".into()));
            }
            Ok(Win32Api)
        }
    }

    impl NativeApi for Win32Api {
        fn dpi_enter(&self) -> Result<isize, String> {
            // SAFETY: plain user32 call on this thread.
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(-4isize as *mut _)) };
            if previous.0.is_null() {
                return Err("cannot establish per-monitor-v2 thread DPI context".into());
            }
            Ok(previous.0 as isize)
        }

        fn dpi_exit(&self, previous: isize) {
            // SAFETY: restores the context returned by dpi_enter on this thread.
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(previous as *mut _)) };
        }

        fn inspect(&self, handle: isize) -> Result<WindowStatus, String> {
            let window = hwnd(handle);
            // SAFETY: user32 queries on a window handle; they validate the handle.
            unsafe {
                if !IsWindow(Some(window)).as_bool() {
                    return Ok(WindowStatus { hwnd: handle, pid: 0, alive: false, visible: false, minimized: false,
                                             client_size: (0, 0), screen_origin: (0, 0), foreground: 0 });
                }
                let mut pid = 0u32;
                if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 {
                    return Err("cannot identify target process".into());
                }
                let mut rect = RECT::default();
                if GetClientRect(window, &mut rect).is_err() {
                    return Err("cannot inspect target client rectangle".into());
                }
                let mut point = POINT::default();
                if !ClientToScreen(window, &mut point).as_bool() {
                    return Err("cannot inspect target client screen origin".into());
                }
                Ok(WindowStatus {
                    hwnd: handle, pid, alive: true,
                    visible: IsWindowVisible(window).as_bool(), minimized: IsIconic(window).as_bool(),
                    client_size: (rect.right - rect.left, rect.bottom - rect.top),
                    screen_origin: (point.x, point.y), foreground: GetForegroundWindow().0 as isize,
                })
            }
        }

        fn window_at(&self, point: (i32, i32)) -> (isize, u32) {
            // SAFETY: user32 queries; null results are handled.
            unsafe {
                let hit = WindowFromPoint(POINT { x: point.0, y: point.1 });
                if hit.0.is_null() {
                    return (0, 0);
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hit, Some(&mut pid));
                // GA_ROOT; child client controls allowed.
                let root = GetAncestor(hit, GA_ROOT);
                ((if root.0.is_null() { hit } else { root }).0 as isize, pid)
            }
        }

        fn virtual_desktop(&self) -> (i32, i32, i32, i32) {
            // SAFETY: plain metric queries.
            let metric = |index| unsafe { GetSystemMetrics(SYSTEM_METRICS_INDEX(index)) };
            (metric(76), metric(77), metric(78), metric(79))
        }

        fn modifiers(&self) -> Vec<&'static str> {
            // SAFETY: plain key-state queries.
            MODIFIERS.iter().filter(|(vk, _)| unsafe { GetAsyncKeyState(*vk) } as u16 & 0x8000 != 0)
                .map(|(_, name)| *name).collect()
        }

        fn scan_code(&self, key: &str, handle: isize) -> Result<(u16, bool), String> {
            let vk = virtual_key(key).ok_or("unsupported native key")?;
            // SAFETY: user32 queries on a window handle and a layout handle.
            let scan = unsafe {
                let mut pid = 0u32;
                let thread = GetWindowThreadProcessId(hwnd(handle), Some(&mut pid));
                let layout = GetKeyboardLayout(thread);
                MapVirtualKeyExW(vk as u32, MAP_VIRTUAL_KEY_TYPE(4), Some(layout))
            };
            if scan == 0 || !matches!(scan >> 8, 0 | 0xE0) {
                return Err("unsupported or missing key scan code".into());
            }
            Ok(((scan & 0xFF) as u16, scan & 0xE000 != 0))
        }

        fn send(&self, events: &[INPUT]) -> Result<i64, String> {
            type WinInput = windows::Win32::UI::Input::KeyboardAndMouse::INPUT;
            // SAFETY: INPUT mirrors the Windows layout (size checked in new()).
            let native = unsafe { std::slice::from_raw_parts(events.as_ptr() as *const WinInput, events.len()) };
            // SAFETY: SendInput reads `native` only.
            unsafe {
                SetLastError(WIN32_ERROR(0));
                Ok(SendInput(native, std::mem::size_of::<WinInput>() as i32) as i64)
            }
        }

        fn last_error(&self) -> u32 {
            // SAFETY: reads this thread's last-error value.
            unsafe { GetLastError().0 }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyEncoding {
    key: String,
    scan_code_mode: bool,
    scan: u16,
    extended: bool,
}

fn keyboard(encoding: &KeyEncoding, up: bool, tag: u64) -> INPUT {
    let mut flags = if encoding.scan_code_mode {
        KEYEVENTF_SCANCODE | if encoding.extended { KEYEVENTF_EXTENDEDKEY } else { 0 }
    } else { 0 };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let mut event = INPUT::zeroed(1);
    event.payload.ki = KEYBDINPUT {
        w_vk: if encoding.scan_code_mode { 0 } else { virtual_key(&encoding.key).unwrap_or(0) },
        w_scan: if encoding.scan_code_mode { encoding.scan } else { 0 },
        dw_flags: flags, time: 0, dw_extra_info: tag as usize,
    };
    event
}

fn mouse(flags: u32, tag: u64, x: i32, y: i32, data: u32) -> INPUT {
    let mut event = INPUT::zeroed(0);
    event.payload.mi = MOUSEINPUT { dx: x, dy: y, mouse_data: data, dw_flags: flags, time: 0, dw_extra_info: tag as usize };
    event
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Python's `round()` of a float to an `int`, as SendInput coordinates.
fn round_coordinate(value: f64) -> i32 {
    pyjson::round_int(value) as i32
}

pub struct DispatcherOptions {
    pub history_capacity: Option<i64>,
    pub journal: Option<Arc<dyn Journal>>,
    pub api: Option<Arc<dyn NativeApi>>,
    pub minimum_key_hold_seconds: f64,
    pub keyboard_mode: String,
    pub minimum_mouse_hold_seconds: f64,
    pub minimum_mouse_settle_seconds: f64,
}

impl Default for DispatcherOptions {
    fn default() -> Self {
        DispatcherOptions {
            history_capacity: None, journal: None, api: None, minimum_key_hold_seconds: 0.,
            keyboard_mode: "scan_code".into(), minimum_mouse_hold_seconds: 0., minimum_mouse_settle_seconds: 0.,
        }
    }
}

/// Delivery history has its own lock: a delivery contract consulted mid-dispatch, while
/// the dispatch state lock is held, may read it (Python's RLock allowed the same).
#[derive(Default)]
struct History {
    deliveries: VecDeque<DeliveryRecord>,
    total: u64,
    evicted: u64,
}

struct DState {
    error: Option<String>,
    last_processed_sequence: u64,
    logging_gaps: u64,
    keys: BTreeMap<String, KeyEncoding>,
    key_down_at: HashMap<String, f64>,
    keyboard_mode: String,
    buttons: BTreeSet<String>,
    started: bool,
}

/// Consume one recording backend for one pinned HWND/PID/layout session.
///
/// Release-only emergency input may bypass the foreground guard for keys/buttons this
/// dispatcher inserted, since leaving those held would leak input state. A PageDown
/// cleanup press always requires the original window to pass every guard. No press is
/// forwarded on focus loss. Delivery history is a rolling recent window.
pub struct NativeInputDispatcher {
    pub backend: Arc<RecordingInputBackend>,
    pub hwnd: isize,
    pub pid: u32,
    pub expected_size: (i32, i32),
    pub expected_origin: (i32, i32),
    session_id: String,
    layout_id: String,
    api: Arc<dyn NativeApi>,
    state: Mutex<DState>,
    history: Mutex<History>,
    stop_event: Event,
    thread: Mutex<Option<JoinHandle<()>>>,
    history_capacity: usize,
    journal: Option<Arc<dyn Journal>>,
    pub minimum_key_hold_seconds: f64,
    pub minimum_mouse_hold_seconds: f64,
    pub minimum_mouse_settle_seconds: f64,
}

fn check_seconds(value: f64, message: &str) -> Result<(), ValueError> {
    if !value.is_finite() || !(0. ..=0.5).contains(&value) {
        return Err(ValueError(message.into()));
    }
    Ok(())
}

impl NativeInputDispatcher {
    pub fn new(backend: Arc<RecordingInputBackend>, hwnd: isize, pid: u32, expected_size: (i32, i32),
               expected_origin: (i32, i32), options: DispatcherOptions) -> Result<Self, ValueError> {
        if options.keyboard_mode != "scan_code" && options.keyboard_mode != "virtual_key" {
            return Err(ValueError("keyboard_mode must be scan_code or virtual_key".into()));
        }
        check_seconds(options.minimum_key_hold_seconds, "minimum_key_hold_seconds must be between zero and .5")?;
        check_seconds(options.minimum_mouse_hold_seconds, "minimum_mouse_hold_seconds must be between zero and .5")?;
        check_seconds(options.minimum_mouse_settle_seconds, "minimum_mouse_settle_seconds must be between zero and .5")?;
        if hwnd <= 0 || pid == 0 {
            return Err(ValueError("hwnd and pid must be positive integers".into()));
        }
        if expected_size.0 <= 0 || expected_size.1 <= 0 {
            return Err(ValueError("invalid expected client geometry".into()));
        }
        if (expected_size.0 as i64, expected_size.1 as i64) != (backend.width(), backend.height()) {
            return Err(ValueError("recording frame must match native client pixel dimensions".into()));
        }
        let history_capacity = options.history_capacity.unwrap_or(backend.record_capacity() as i64);
        if history_capacity < 1 {
            return Err(ValueError("native delivery history capacity must be a positive integer".into()));
        }
        let api: Arc<dyn NativeApi> = match options.api {
            Some(api) => api,
            None => default_api()?,
        };
        Ok(NativeInputDispatcher {
            session_id: backend.session_id(), layout_id: backend.layout_id(),
            backend, hwnd, pid, expected_size, expected_origin, api,
            state: Mutex::new(DState {
                error: None, last_processed_sequence: 0, logging_gaps: 0, keys: BTreeMap::new(), key_down_at: HashMap::new(),
                keyboard_mode: options.keyboard_mode, buttons: BTreeSet::new(), started: false,
            }),
            history: Mutex::default(),
            stop_event: Event::new(), thread: Mutex::new(None),
            history_capacity: history_capacity as usize, journal: options.journal,
            minimum_key_hold_seconds: options.minimum_key_hold_seconds,
            minimum_mouse_hold_seconds: options.minimum_mouse_hold_seconds,
            minimum_mouse_settle_seconds: options.minimum_mouse_settle_seconds,
        })
    }

    fn history(&self) -> MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock(&self) -> MutexGuard<'_, DState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    /// Tracked inserted downs, not an independent physical-state observation.
    pub fn injected_held_keys(&self) -> Vec<String> {
        self.lock().keys.keys().cloned().collect()
    }

    pub fn injected_held_buttons(&self) -> Vec<String> {
        self.lock().buttons.iter().cloned().collect()
    }

    /// Encoding mode for later key downs; held keys keep the encoding they went down with.
    pub fn set_keyboard_mode(&self, mode: &str) {
        self.lock().keyboard_mode = mode.into();
    }

    /// The recent bounded window, not a complete lifetime audit trail.
    pub fn deliveries(&self) -> Vec<DeliveryRecord> {
        self.history().deliveries.iter().cloned().collect()
    }

    pub fn delivery_stats(&self) -> Value {
        // State before history, the order a dispatch takes them in.
        let st = self.lock();
        let history = self.history();
        json!({"total": history.total, "retained": history.deliveries.len(), "evicted": history.evicted,
               "logging_gaps": st.logging_gaps, "history_capacity": self.history_capacity,
               "last_processed_sequence": st.last_processed_sequence})
    }

    fn submit(&self, st: &mut DState, event: Value) {
        if let Some(journal) = &self.journal
            && journal.submit(event) != Ok(true) {
            st.logging_gaps += 1;
        }
    }

    fn delivery(&self, st: &mut DState, record: Option<&ActionRecord>, outcome: &str, requested: i64, inserted: i64,
                reason: &str, error_code: u32) -> DeliveryRecord {
        let sequence = record.map_or(0, |r| r.sequence);
        let result = DeliveryRecord {
            request_sequence: record.map(|r| r.sequence), at: monotonic(),
            kind: record.map_or("emergency_release".into(), |r| r.kind.clone()),
            outcome: outcome.into(), requested_count: requested, inserted_count: inserted,
            extra_info: tag_of(sequence), reason: truncate(reason, 512), error_code,
            evidence: "windows_input_stream_insertion".into(),
        };
        {
            let mut history = self.history();
            if history.deliveries.len() == self.history_capacity {
                history.evicted += 1;
                history.deliveries.pop_front();
            }
            history.deliveries.push_back(result.clone());
            history.total += 1;
        }
        if self.journal.is_some() {
            self.submit(st, json!({"event": "native_delivery", "record": result.to_value()}));
        }
        result
    }

    fn guard(&self, st: &DState, point: Option<(i32, i32)>) -> Result<(), String> {
        let status = self.api.inspect(self.hwnd)?;
        if !status.alive || status.hwnd != self.hwnd || status.pid != self.pid || !status.visible || status.minimized {
            return Err("target is dead, hidden, minimized, or has a different identity".into());
        }
        if status.foreground != self.hwnd {
            return Err("target is not the exact foreground window".into());
        }
        if status.client_size != self.expected_size || status.screen_origin != self.expected_origin {
            return Err("target client size or screen origin changed".into());
        }
        for modifier in self.api.modifiers() {
            if !st.keys.contains_key(modifier) {
                return Err(format!("external modifier held: {modifier}"));
            }
        }
        if let Some(point) = point
            && self.api.window_at(point) != (self.hwnd, self.pid) {
            return Err("client point is covered by a different window or process".into());
        }
        Ok(())
    }

    /// At most two release attempts; never add any key/button down here.
    fn release_injected(&self, st: &mut DState, reason: &str) {
        for _ in 0..2 {
            let keys: Vec<String> = st.keys.keys().cloned().collect();
            let buttons: Vec<String> = st.buttons.iter().cloned().collect();
            if keys.is_empty() && buttons.is_empty() {
                return;
            }
            let tag = tag_of(0);
            let mut events: Vec<INPUT> = keys.iter().map(|k| keyboard(&st.keys[k], true, tag)).collect();
            events.extend(buttons.iter().map(|b| mouse(button_flags(b).unwrap().1, tag, 0, 0, 0)));
            let attempt = (|| {
                let inserted = self.api.send(&events)?;
                if !(0..=events.len() as i64).contains(&inserted) {
                    return Err("invalid cleanup SendInput insertion count".to_string());
                }
                for index in 0..inserted as usize {
                    if index < keys.len() {
                        st.keys.remove(&keys[index]);
                        st.key_down_at.remove(&keys[index]);
                    } else {
                        st.buttons.remove(&buttons[index - keys.len()]);
                    }
                }
                let complete = inserted == events.len() as i64;
                let error_code = if complete { 0 } else { self.api.last_error() };
                self.delivery(st, None, if complete { "injected" } else { "partial" }, events.len() as i64, inserted,
                              reason, error_code);
                Ok(())
            })();
            if let Err(error) = attempt {
                let prefix = st.error.clone().unwrap_or_else(|| reason.into());
                st.error = Some(truncate(&format!("{prefix}; cleanup release failed: {error}"), 512));
                return;
            }
        }
        if !st.keys.is_empty() || !st.buttons.is_empty() {
            let prefix = st.error.clone().unwrap_or_else(|| reason.into());
            st.error = Some(truncate(&format!("{prefix}; cleanup release remained incomplete"), 512));
        }
    }

    fn fail(&self, st: &mut DState, reason: &str) {
        if st.error.is_none() {
            st.error = Some(truncate(reason, 512));
        }
        self.backend.cancel(&truncate(&format!("native dispatcher: {reason}"), 512));
        self.release_injected(st, reason);
    }

    /// Synchronous test/integration entry; the caller must already have dequeued `record`.
    pub fn dispatch(&self, record: &ActionRecord) -> DeliveryRecord {
        let mut st = self.lock();
        self.dispatch_locked(&mut st, record)
    }

    fn dispatch_locked(&self, st: &mut DState, record: &ActionRecord) -> DeliveryRecord {
        let result = match self.api.dpi_enter() {
            Err(error) => {
                let result = self.delivery(st, Some(record), "failed", 0, 0, &error, 0);
                self.fail(st, &error);
                result
            }
            Ok(previous) => {
                let result = match self.dispatch_body(st, record) {
                    Ok(result) => result,
                    Err(error) => {
                        let result = self.delivery(st, Some(record), "failed", 0, 0, &error, 0);
                        self.fail(st, &error);
                        result
                    }
                };
                self.api.dpi_exit(previous);
                result
            }
        };
        self.backend.report_delivery(record, &result.outcome);
        result
    }

    /// A client point as SendInput absolute coordinates, after its own guard.
    fn absolute(&self, st: &DState, x: Option<i64>, y: Option<i64>) -> Result<(i32, i32), String> {
        let (Some(x), Some(y)) = (x, y) else { return Err("invalid client point".into()) };
        if !(0..self.expected_size.0 as i64).contains(&x) || !(0..self.expected_size.1 as i64).contains(&y) {
            return Err("invalid client point".into());
        }
        let point = (self.expected_origin.0 + x as i32, self.expected_origin.1 + y as i32);
        self.guard(st, Some(point))?;
        self.desktop_coordinates(point)
    }

    fn desktop_coordinates(&self, point: (i32, i32)) -> Result<(i32, i32), String> {
        let (left, top, width, height) = self.api.virtual_desktop();
        if width < 2 || height < 2 || !(left <= point.0 && point.0 < left + width) || !(top <= point.1 && point.1 < top + height) {
            return Err("point outside valid virtual desktop".into());
        }
        Ok((round_coordinate((point.0 - left) as f64 * 65535. / (width - 1) as f64),
            round_coordinate((point.1 - top) as f64 * 65535. / (height - 1) as f64)))
    }

    /// Press at the record's point, move to its to_x/to_y in steps, release. Both ends are
    /// guarded (focus, cover); the button is owned from the down, so any failure releases it.
    fn drag(&self, st: &mut DState, record: &ActionRecord, tag: u64) -> Result<DeliveryRecord, String> {
        let (steps, hold, step_seconds) = (12i64, 0.25, 0.03);
        let button = record.button.clone().unwrap_or_default();
        let (down, up) = button_flags(&button).ok_or("unsupported mouse button")?;
        let start = self.absolute(st, record.x, record.y)?;
        let int = |name| match record.meta(name) { Some(Scalar::Int(v)) => Some(*v), _ => None };
        let (to_x, to_y) = (int("to_x"), int("to_y"));
        // The drop point is checked before anything is pressed.
        self.absolute(st, to_x, to_y)?;
        let (to_x, to_y) = (to_x.unwrap(), to_y.unwrap());
        if self.backend.canceled() {
            return Ok(self.delivery(st, Some(record), "skipped_canceled", 0, 0, "", 0));
        }
        if !self.backend.delivery_allowed(record) {
            return Ok(self.delivery(st, Some(record), "skipped_dependency", 0, 0, "", 0));
        }
        let movement = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        let total = 2 + steps + 1;
        let mut sent = self.api.send(&[mouse(movement, tag, start.0, start.1, 0)])?;
        st.buttons.insert(button.clone()); // from here a failure releases it (emergency path)
        sent += self.api.send(&[mouse(down, tag, 0, 0, 0)])?;
        std::thread::sleep(Duration::from_secs_f64(hold));
        let (x0, y0) = (record.x.unwrap(), record.y.unwrap());
        for i in 1..=steps {
            let x = pyjson::round_int(x0 as f64 + (to_x - x0) as f64 * i as f64 / steps as f64);
            let y = pyjson::round_int(y0 as f64 + (to_y - y0) as f64 * i as f64 / steps as f64);
            let (ax, ay) = self.absolute(st, Some(x), Some(y))?;
            sent += self.api.send(&[mouse(movement, tag, ax, ay, 0)])?;
            std::thread::sleep(Duration::from_secs_f64(step_seconds));
        }
        std::thread::sleep(Duration::from_secs_f64(hold));
        let released = self.api.send(&[mouse(up, tag, 0, 0, 0)])?;
        sent += released;
        if released != 0 {
            st.buttons.remove(&button);
        }
        let result = self.delivery(st, Some(record), if sent == total { "injected" } else { "partial" }, total, sent, "", 0);
        if sent != total {
            self.fail(st, &format!("SendInput inserted {sent}/{total} drag events"));
        }
        Ok(result)
    }

    /// Sleep in .01 s slices until `seconds` pass; true when cancellation or stop cut it short.
    fn interruptible_wait(&self, seconds: f64) -> bool {
        let deadline = monotonic() + seconds;
        loop {
            let remaining = deadline - monotonic();
            if remaining <= 0. {
                return false;
            }
            if self.backend.canceled() || self.stop_event.wait(Some(remaining.min(0.01))) {
                return true;
            }
        }
    }

    /// Keep an inserted down across render frames; always release our hold. A
    /// partial/exceptional up is handled by the emergency release path.
    fn send_mouse_with_hold(&self, st: &mut DState, events: &[INPUT], button: &str, record: &ActionRecord)
        -> Result<Sent, String> {
        let mut moved = 0;
        if self.minimum_mouse_settle_seconds > 0. {
            moved = self.api.send(&events[..1])?;
            if !(0..=1).contains(&moved) {
                return Err("invalid mouse-move insertion count".into());
            }
            if moved != 1 {
                return Ok(Sent::Count(moved));
            }
            if self.interruptible_wait(self.minimum_mouse_settle_seconds) {
                return Ok(Sent::Count(moved));
            }
            let point = (self.expected_origin.0 + record.x.unwrap() as i32, self.expected_origin.1 + record.y.unwrap() as i32);
            self.guard(st, Some(point))?;
            if self.backend.canceled() || self.stop_event.is_set() {
                return Ok(Sent::Count(moved));
            }
            if !self.backend.delivery_allowed(record) {
                return Ok(Sent::ContractWithheld);
            }
        }
        // A failed native down call has uncertain insertion: own its release.
        st.buttons.insert(button.into());
        let inserted = self.api.send(if moved != 0 { &events[1..2] } else { &events[..2] })?;
        let expected_down = if moved != 0 { 1 } else { 2 };
        if !(0..=expected_down).contains(&inserted) {
            st.buttons.insert(button.into());
            return Err("invalid mouse-down insertion count".into());
        }
        if inserted != expected_down {
            st.buttons.remove(button);
            return Ok(Sent::Count(moved + inserted));
        }
        st.buttons.insert(button.into());
        let down_at = monotonic();
        self.interruptible_wait(self.minimum_mouse_hold_seconds);
        // Release only the button we inserted, even if focus changed meanwhile.
        let released = self.api.send(&events[2..])?;
        let up_at = monotonic();
        if !(0..=1).contains(&released) {
            return Err("invalid mouse-up insertion count".into());
        }
        if released != 0 {
            st.buttons.remove(button);
        }
        if self.journal.is_some() {
            let interrupted = self.backend.canceled() || self.stop_event.is_set();
            self.submit(st, json!({"event": "native_mouse_hold", "request_sequence": record.sequence, "button": button,
                "down_at": pyjson::float(down_at), "up_at": pyjson::float(up_at),
                "requested_seconds": pyjson::float(self.minimum_mouse_hold_seconds),
                "actual_seconds": pyjson::float(up_at - down_at), "interrupted": interrupted,
                "up_inserted": released == 1}));
        }
        Ok(Sent::Count(moved + inserted + released))
    }

    fn send_wheel_with_settle(&self, st: &DState, events: &[INPUT], record: &ActionRecord) -> Result<Sent, String> {
        let moved = self.api.send(&events[..1])?;
        if !(0..=1).contains(&moved) {
            return Err("invalid wheel pointer-move insertion count".into());
        }
        if moved != 1 {
            return Ok(Sent::Count(moved));
        }
        if self.interruptible_wait(self.minimum_mouse_settle_seconds.max(0.05)) {
            return Ok(Sent::Count(moved));
        }
        let point = (self.expected_origin.0 + record.x.unwrap() as i32, self.expected_origin.1 + record.y.unwrap() as i32);
        self.guard(st, Some(point))?;
        if self.backend.canceled() || self.stop_event.is_set() {
            return Ok(Sent::Count(moved));
        }
        if !self.backend.delivery_allowed(record) {
            return Ok(Sent::ContractWithheld);
        }
        let inserted = self.api.send(&events[1..])?;
        if !(0..=1).contains(&inserted) {
            return Err("invalid wheel insertion count".into());
        }
        Ok(Sent::Count(moved + inserted))
    }

    fn dispatch_body(&self, st: &mut DState, record: &ActionRecord) -> Result<DeliveryRecord, String> {
        let cleanup = record.is_cleanup();
        let key = record.key.clone().unwrap_or_default();
        let kind = record.kind.as_str();
        // Dwell starts at confirmed insertion, not request enqueue. Shutdown interrupts
        // the wait; emergency releases never wait.
        if kind == "key_up"
            && let Some(down_at) = st.key_down_at.get(&key) {
            let until = down_at + self.minimum_key_hold_seconds;
            loop {
                let remaining = until - monotonic();
                if remaining <= 0. || self.stop_event.wait(Some(remaining)) {
                    break;
                }
            }
        }
        if !(1..=MAX_INPUT_SEQUENCE).contains(&record.sequence) {
            return Err("request sequence outside supported tag range".into());
        }
        if record.sequence <= st.last_processed_sequence {
            self.fail(st, "replayed or out-of-order request sequence");
            return Ok(self.delivery(st, Some(record), "rejected_replay", 0, 0, "", 0));
        }
        st.last_processed_sequence = record.sequence;
        if record.session_id != self.session_id || record.layout_id != self.layout_id {
            return Err("record session or layout mismatch".into());
        }
        if self.backend.session_id() != self.session_id || self.backend.layout_id() != self.layout_id {
            return Err("recording backend session or layout changed".into());
        }
        if record.coordinate_space != "frame" {
            return Err("record is not in frame coordinates".into());
        }
        if cleanup && !(kind == "key_up" || (kind == "key_down" && record.key.as_deref() == Some("PageDown"))) {
            return Err("unsupported cleanup action".into());
        }
        // A press-up can already be dequeued when cancellation empties the queue. Only
        // the dispatcher knows a down was inserted; preserve its matching release.
        let injected_release = kind == "key_up" && record.key.as_ref().is_some_and(|k| st.keys.contains_key(k));
        if (self.backend.canceled() || st.error.is_some() || self.stop_event.is_set()) && !cleanup && !injected_release {
            return Ok(self.delivery(st, Some(record), "skipped_canceled", 0, 0, "", 0));
        }
        if kind == "key_up" && !injected_release {
            return Ok(self.delivery(st, Some(record), "skipped_not_injected", 0, 0, "", 0));
        }
        let release_only = (cleanup || self.backend.canceled()) && injected_release;
        if !release_only {
            if st.error.is_some() || self.stop_event.is_set() {
                return Ok(self.delivery(st, Some(record), "skipped_shutdown", 0, 0, "", 0));
            }
            self.guard(st, None)?;
        }
        let tag = tag_of(record.sequence);
        let mut button: Option<String> = None;
        let mut point: Option<(i32, i32)> = None;
        let mut encoding: Option<KeyEncoding> = None;
        let mut events: Vec<INPUT> = Vec::new();
        match kind {
            "key_down" | "key_up" => {
                if record.key.as_deref().and_then(virtual_key).is_none() {
                    return Err("unsupported native key".into());
                }
                let chosen = if kind == "key_down" {
                    if st.keys.contains_key(&key) {
                        return Err("duplicate injected key down".into());
                    }
                    if st.keyboard_mode == "scan_code" {
                        let (scan, extended) = self.api.scan_code(&key, self.hwnd)?;
                        KeyEncoding { key: key.clone(), scan_code_mode: true, scan, extended }
                    } else {
                        KeyEncoding { key: key.clone(), scan_code_mode: false, scan: 0, extended: false }
                    }
                } else {
                    st.keys[&key].clone()
                };
                events.push(keyboard(&chosen, kind == "key_up", tag));
                encoding = Some(chosen);
            }
            "mouse_drag" => return self.drag(st, record, tag),
            "mouse_move" | "mouse_click" | "mouse_wheel" => {
                let (Some(x), Some(y)) = (record.x, record.y) else { return Err("invalid client point".into()) };
                if !(0..self.expected_size.0 as i64).contains(&x) || !(0..self.expected_size.1 as i64).contains(&y) {
                    return Err("invalid client point".into());
                }
                let at = (self.expected_origin.0 + x as i32, self.expected_origin.1 + y as i32);
                point = Some(at);
                self.guard(st, point)?;
                let (ax, ay) = self.desktop_coordinates(at)?;
                events.push(mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, tag, ax, ay, 0));
                if kind == "mouse_click" {
                    let name = record.button.clone().unwrap_or_default();
                    let (down, up) = button_flags(&name).ok_or("unsupported mouse button")?;
                    // Optional settle/hold phases split this ordered batch.
                    events.push(mouse(down, tag, 0, 0, 0));
                    events.push(mouse(up, tag, 0, 0, 0));
                    button = Some(name);
                } else if kind == "mouse_wheel" {
                    let steps = record.wheel_steps.filter(|s| *s == -1 || *s == 1)
                        .ok_or("wheel steps must be exactly one notch")?;
                    events.push(mouse(MOUSEEVENTF_WHEEL, tag, 0, 0, (steps * WHEEL_DELTA) as i32 as u32));
                }
            }
            _ => return Err("unsupported action kind".into()),
        }
        // Recheck geometry/focus after encoding, then cancellation.
        if !release_only {
            self.guard(st, point)?;
        }
        let requested = events.len() as i64;
        if self.backend.canceled() && !cleanup && !injected_release {
            return Ok(self.delivery(st, Some(record), "skipped_canceled", requested, 0, "", 0));
        }
        if !self.backend.delivery_allowed(record) && !injected_release {
            return Ok(self.delivery(st, Some(record), "skipped_dependency", requested, 0, "", 0));
        }
        let phased_mouse = button.is_some()
            && (self.minimum_mouse_hold_seconds > 0. || self.minimum_mouse_settle_seconds > 0.);
        let sent = if kind == "mouse_wheel" {
            self.send_wheel_with_settle(st, &events, record)
        } else if phased_mouse {
            self.send_mouse_with_hold(st, &events, button.as_deref().unwrap(), record)
        } else {
            self.api.send(&events).map(Sent::Count)
        };
        let inserted = match sent {
            Ok(Sent::Count(inserted)) => inserted,
            // Only the pointer move went in; no button or key is held.
            Ok(Sent::ContractWithheld) => {
                return Ok(self.delivery(st, Some(record), "skipped_dependency", requested, 1, "", 0));
            }
            Err(error) => {
                // A native exception provides no insertion count. Release any offered
                // downs conservatively and retain uncertainty.
                if kind == "key_down" {
                    st.keys.insert(key.clone(), encoding.clone().unwrap());
                } else if let Some(name) = &button
                    && !phased_mouse {
                    st.buttons.insert(name.clone());
                }
                return Err(error);
            }
        };
        if !(0..=requested).contains(&inserted) {
            if kind == "key_down" {
                st.keys.insert(key.clone(), encoding.clone().unwrap());
            } else if let Some(name) = &button {
                st.buttons.insert(name.clone());
            }
            return Err("invalid SendInput insertion count".into());
        }
        if kind == "key_down" && inserted != 0 {
            st.keys.insert(key.clone(), encoding.clone().unwrap());
            st.key_down_at.insert(key.clone(), monotonic());
        } else if kind == "key_up" && inserted != 0 {
            st.keys.remove(&key);
            st.key_down_at.remove(&key);
        } else if let Some(name) = &button
            && inserted >= 2 {
            st.buttons.insert(name.clone());
            if inserted == 3 {
                st.buttons.remove(name);
            }
        }
        let complete = inserted == requested;
        let error_code = if complete { 0 } else { self.api.last_error() };
        let result = self.delivery(st, Some(record), if complete { "injected" } else { "partial" }, requested, inserted,
                                   "", error_code);
        if kind == "key_down" && complete {
            st.key_down_at.insert(key.clone(), result.at);
        }
        if !complete {
            self.fail(st, &format!("SendInput inserted {inserted}/{requested} events (error {error_code})"));
        }
        Ok(result)
    }

    pub fn start(self: &Arc<Self>) -> Result<(), NativeDispatchError> {
        let mut st = self.lock();
        if st.started || self.stop_event.is_set() {
            return Err(NativeDispatchError("dispatcher can only be started once".into()));
        }
        let previous = self.api.dpi_enter().map_err(NativeDispatchError)?;
        let guarded = self.guard(&st, None);
        self.api.dpi_exit(previous);
        guarded.map_err(NativeDispatchError)?;
        st.started = true;
        let dispatcher = Arc::clone(self);
        let handle = std::thread::Builder::new().name("bsgo-native-input".into())
            .spawn(move || dispatcher.run()).map_err(|e| NativeDispatchError(e.to_string()))?;
        *self.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(())
    }

    fn run(&self) {
        while !self.stop_event.is_set() {
            if let Ok(Some(record)) = self.backend.get_action(Some(0.02)) {
                self.dispatch(&record);
            }
        }
        let mut st = self.lock();
        let Ok(previous) = self.api.dpi_enter() else { return };
        self.backend.cancel("native dispatcher stopped");
        // Bounded queue now contains cleanup only. Consume its evidence; no new stop
        // press is injected once shutdown has begun.
        for record in self.backend.drain(None) {
            self.dispatch_locked(&mut st, &record);
        }
        self.release_injected(&mut st, "native dispatcher stopped");
        self.api.dpi_exit(previous);
    }

    /// The consumer thread is still running.
    pub fn thread_alive(&self) -> bool {
        self.thread.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Cancel, stop the consumer and release every injected hold; true when nothing
    /// this dispatcher inserted is still held.
    pub fn stop(&self, timeout: f64) -> Result<bool, NativeDispatchError> {
        if !timeout.is_finite() || timeout < 0. {
            return Err(NativeDispatchError("timeout must be finite and nonnegative".into()));
        }
        self.backend.cancel("native dispatcher stop requested");
        self.stop_event.set();
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = thread.as_ref() {
            if handle.thread().id() == std::thread::current().id() {
                return Ok(false);
            }
            let deadline = Instant::now() + Duration::from_secs_f64(timeout);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if !handle.is_finished() {
                return Ok(false);
            }
            let _ = thread.take().unwrap().join();
        } else if !self.lock().started {
            let mut st = self.lock();
            let previous = self.api.dpi_enter().map_err(NativeDispatchError)?;
            for record in self.backend.drain(None) {
                self.dispatch_locked(&mut st, &record);
            }
            self.release_injected(&mut st, "native dispatcher stopped");
            self.api.dpi_exit(previous);
        }
        let st = self.lock();
        Ok(st.keys.is_empty() && st.buttons.is_empty())
    }
}

#[cfg(windows)]
fn default_api() -> Result<Arc<dyn NativeApi>, ValueError> {
    Win32Api::new().map(|api| Arc::new(api) as Arc<dyn NativeApi>).map_err(|e| ValueError(e.0))
}

#[cfg(not(windows))]
fn default_api() -> Result<Arc<dyn NativeApi>, ValueError> {
    Err(ValueError("NativeInputDispatcher requires Windows".into()))
}
