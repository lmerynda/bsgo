//! Side-panel window beside the game (`dock_window.py`).
//!
//! Placement never sends the game input. The one focus change: a panel sent behind the
//! game while it holds the keyboard (a freshly opened window) hands focus back to the
//! game, or keys typed into the game would go to the hidden panel.
//!
//! The Win32 surface is the `DockWin32` trait (Python's duck-typed `win32`); a missing
//! window is `None` where Python passed a null handle.

use crate::input::ValueError;
use crate::sync::Event;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub const PANEL_TITLE: &str = "BSGO Wingman";
pub const PANEL_WIDTH: i32 = 640;
pub const GAME_TITLE: &str = "Battlestar Galactica Online";
pub const HWND_TOPMOST: isize = -1;
pub const HWND_NOTOPMOST: isize = -2;
pub const HWND_BOTTOM: isize = 1;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const GWL_EXSTYLE: i32 = -20;
pub const WS_EX_NOACTIVATE: isize = 0x0800_0000;

/// Window layer per dock mode. Beside the game the panel stays on top and never takes
/// focus. Over a game that fills the screen (one monitor) it sits behind the game, so
/// captures see the game, and Alt+Tab or the taskbar brings it up.
pub fn layer(mode: &str) -> &'static str {
    match mode {
        "beside_right" => "topmost",
        "over_game" => "bottom",
        "waiting" => "normal",
        other => panic!("KeyError: {other:?}"),
    }
}

/// The native panel (wingman-app/desktop, `gradlew :desktop:createDistributable`): one
/// fixed path per checkout, the same window the phone app shows.
pub fn panel_app() -> PathBuf {
    crate::fixtures::repo_root().join("wingman-app/desktop/build/compose/binaries/main/app/Wingman/Wingman.exe")
}

/// (left, top, right, bottom).
pub type Rect = (i32, i32, i32, i32);
/// (x, y, width, height, mode).
pub type Placement = (i32, i32, i32, i32, &'static str);

fn overlap(a: Rect, b: Rect) -> i64 {
    let width = a.2.min(b.2) - a.0.max(b.0);
    let height = a.3.min(b.3) - a.1.max(b.1);
    width.max(0) as i64 * height.max(0) as i64
}

/// Return (x, y, width, height, mode) for rectangles given as (left, top, right, bottom).
///
/// The panel takes the right edge of the screen the game is on, top to bottom of that
/// screen's work area (never under the taskbar or off-screen). It overlaps the game
/// only if the game reaches that edge. Without a game it waits on the primary screen.
pub fn dock_placement(game: Option<Rect>, monitors: &[Rect], width: i32) -> Result<Placement, ValueError> {
    if monitors.is_empty() {
        return Err(ValueError("monitor_work_areas_required".into()));
    }
    // Python's max() keeps the first of equal keys.
    let home = match game {
        None => monitors[0],
        Some(game) => monitors.iter().copied()
            .fold(None::<Rect>, |best, area| match best {
                Some(b) if overlap(game, b) >= overlap(game, area) => Some(b),
                _ => Some(area),
            }).unwrap(),
    };
    let width = width.min(home.2 - home.0);
    let x = home.2 - width;
    let mode = match game {
        None => "waiting",
        Some(game) if game.2 > x && overlap(game, (x, home.1, home.2, home.3)) > 0 => "over_game",
        Some(_) => "beside_right",
    };
    Ok((x, home.1, width, home.3 - home.1, mode))
}

/// What the follower needs from Windows.
pub trait DockWin32: Send {
    fn scale(&self, hwnd: Option<isize>) -> f64;
    fn per_monitor_dpi(&self) -> isize;
    fn restore_dpi(&self, previous: isize);
    fn find(&self, title: &str) -> Option<isize>;
    fn rect(&self, hwnd: Option<isize>) -> Option<Rect>;
    fn monitors(&self) -> Vec<Rect>;
    fn place(&mut self, hwnd: isize, x: i32, y: i32, width: i32, height: i32, layer: &str) -> bool;
    fn hand_back(&mut self, panel: isize, game: Option<isize>) -> bool;
}

#[cfg(windows)]
pub use win32::Win32;

#[cfg(windows)]
mod win32 {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
                                        MONITORINFO, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
                                    SetThreadDpiAwarenessContext};
    use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, keybd_event};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic,
                                                  IsWindow, IsWindowVisible, SET_WINDOW_POS_FLAGS, SetForegroundWindow,
                                                  SetWindowLongPtrW, SetWindowPos, WINDOW_LONG_PTR_INDEX};
    use windows::core::{BOOL, HSTRING};

    fn hwnd(value: isize) -> HWND {
        HWND(value as *mut core::ffi::c_void)
    }

    #[derive(Debug, Default)]
    pub struct Win32;

    impl Win32 {
        /// Display scaling of the screen containing physical point (x, y).
        pub fn point_scale(&self, x: i32, y: i32) -> f64 {
            // SAFETY: monitor queries with valid out-pointers.
            unsafe {
                let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
                let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() {
                    return dpi_x as f64 / 96.;
                }
            }
            1.
        }
    }

    unsafe extern "system" fn visit(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the &mut Vec passed by `monitors`, alive for the enumeration.
        unsafe {
            let areas = &mut *(data.0 as *mut Vec<Rect>);
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let work = info.rcWork;
                // Primary monitor first: the waiting position uses areas[0].
                let entry = (work.left, work.top, work.right, work.bottom);
                if info.dwFlags & 1 != 0 { areas.insert(0, entry) } else { areas.push(entry) }
            }
        }
        BOOL(1)
    }

    impl DockWin32 for Win32 {
        fn scale(&self, window: Option<isize>) -> f64 {
            // SAFETY: plain query; 0 for an invalid handle.
            let dpi = window.map_or(0, |w| unsafe { GetDpiForWindow(hwnd(w)) });
            if dpi != 0 { dpi as f64 / 96. } else { 1. }
        }

        fn per_monitor_dpi(&self) -> isize {
            // SAFETY: thread DPI context switch to per-monitor-v2 (-4).
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(-4isize as *mut _)).0 as isize }
        }

        fn restore_dpi(&self, previous: isize) {
            if previous != 0 {
                // SAFETY: restores a context SetThreadDpiAwarenessContext returned.
                unsafe {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(previous as *mut _));
                }
            }
        }

        fn find(&self, title: &str) -> Option<isize> {
            // SAFETY: top-level window lookup by exact title.
            unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok().map(|h| h.0 as isize).filter(|h| *h != 0)
        }

        fn rect(&self, window: Option<isize>) -> Option<Rect> {
            let window = hwnd(window.filter(|w| *w != 0)?);
            // SAFETY: state queries on a handle; all tolerate stale handles.
            unsafe {
                if !IsWindow(Some(window)).as_bool() || !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
                    return None;
                }
                let mut rect = RECT::default();
                GetWindowRect(window, &mut rect).ok()?;
                Some((rect.left, rect.top, rect.right, rect.bottom))
            }
        }

        fn monitors(&self) -> Vec<Rect> {
            let mut areas: Vec<Rect> = Vec::new();
            // SAFETY: the callback only runs during this call, while `areas` lives.
            unsafe {
                let _ = EnumDisplayMonitors(None, None, Some(visit), LPARAM(&mut areas as *mut Vec<Rect> as isize));
            }
            areas
        }

        fn place(&mut self, window: isize, x: i32, y: i32, width: i32, height: i32, layer: &str) -> bool {
            let window = hwnd(window);
            // SAFETY: style and position changes on the panel window.
            unsafe {
                let style = GetWindowLongPtrW(window, WINDOW_LONG_PTR_INDEX(GWL_EXSTYLE));
                // On top beside the game, clicking the panel must not take keyboard focus
                // from the game. Behind the game it must activate, or a click (or the
                // taskbar) could never bring it forward.
                let wanted = if layer == "topmost" { style | WS_EX_NOACTIVATE } else { style & !WS_EX_NOACTIVATE };
                if wanted != style {
                    SetWindowLongPtrW(window, WINDOW_LONG_PTR_INDEX(GWL_EXSTYLE), wanted);
                }
                let after = match layer {
                    "topmost" => HWND_TOPMOST,
                    "normal" => HWND_NOTOPMOST,
                    "bottom" => HWND_BOTTOM,
                    other => panic!("KeyError: {other:?}"),
                };
                SetWindowPos(window, Some(hwnd(after)), x, y, width, height,
                             SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE | SWP_SHOWWINDOW)).is_ok()
            }
        }

        /// Give the foreground to the game, only if the panel has it.
        fn hand_back(&mut self, panel: isize, game: Option<isize>) -> bool {
            let Some(game) = game.filter(|g| *g != 0) else { return false };
            // SAFETY: foreground query; the Alt tap and focus change happen only while our panel is foreground.
            unsafe {
                if GetForegroundWindow().0 as isize != panel {
                    return false;
                }
                // A synthetic Alt tap lets a background process change the foreground.
                keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), 0);
                keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(2), 0);
                SetForegroundWindow(hwnd(game)).as_bool()
            }
        }
    }
}

/// Start the native panel on the dashboard at `url`; `Ok(None)` when it is not built.
///
/// The follower places it by its title, so it needs no position of its own.
pub fn open_panel<P, E>(url: &str, app: &Path, popen: impl FnOnce(Vec<String>) -> Result<P, E>) -> Result<Option<P>, E> {
    if !app.is_file() {
        return Ok(None);
    }
    popen(vec![app.display().to_string(), url.to_string()]).map(Some)
}

/// `subprocess.Popen(args, stdout=DEVNULL, stderr=DEVNULL)`.
pub fn popen(args: Vec<String>) -> std::io::Result<std::process::Child> {
    use std::process::{Command, Stdio};
    Command::new(&args[0]).args(&args[1..]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}

struct FollowerState {
    win32: Option<Box<dyn DockWin32>>,
    panel: Option<isize>,
    placed: Option<Rect>,
    layer: Option<&'static str>,
    released: bool,
    last: Value,
}

/// Keeps the panel snapped beside the game window until the user moves it.
///
/// After each placement the panel's actual rectangle is remembered. If the panel is
/// later found elsewhere, the user dragged or resized it (for example onto a second
/// monitor), so it is left where it is until that window is closed; a newly opened
/// panel docks again.
pub struct DockFollower {
    pub interval: f64,
    pub width: i32,
    state: Arc<Mutex<FollowerState>>,
    stop: Arc<Event>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Default for DockFollower {
    fn default() -> Self {
        Self::new(0.5, None, PANEL_WIDTH)
    }
}

impl DockFollower {
    pub fn new(interval: f64, win32: Option<Box<dyn DockWin32>>, width: i32) -> Self {
        DockFollower {
            interval, width, stop: Arc::new(Event::new()), thread: Mutex::new(None),
            state: Arc::new(Mutex::new(FollowerState {
                win32, panel: None, placed: None, layer: None, released: false,
                last: json!({"panel": false, "game": false, "mode": null, "rect": null}) })),
        }
    }

    pub fn released(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).released
    }

    pub fn last(&self) -> Value {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last.clone()
    }

    /// Use `win32` from now on (Python assigns `follower.win32`).
    pub fn set_win32(&self, win32: Box<dyn DockWin32>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).win32 = Some(win32);
    }

    /// Panics if no Win32 surface was given and `start` has not created one.
    pub fn tick(&self) -> Value {
        Self::tick_state(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()), self.width)
    }

    fn tick_state(state: &mut FollowerState, panel_width: i32) -> Value {
        let mut win32 = state.win32.take().expect("DockFollower has no win32");
        let result = Self::tick_with(state, win32.as_mut(), panel_width);
        state.win32 = Some(win32);
        result
    }

    fn tick_with(state: &mut FollowerState, win32: &mut dyn DockWin32, panel_width: i32) -> Value {
        let panel = win32.find(PANEL_TITLE);
        if panel != state.panel {
            (state.panel, state.placed, state.layer, state.released) = (panel, None, None, false);
        }
        let game = win32.find(GAME_TITLE);
        let game_rect = win32.rect(game);
        let mut current = if panel.is_some() { win32.rect(panel) } else { None };
        if let (Some(c), Some(placed)) = (current, state.placed)
            && c != placed {
            state.released = true;
        }
        if state.released {
            state.last = json!({"panel": true, "game": game_rect.is_some(), "mode": "undocked",
                                "rect": current.map(|r| json!([r.0, r.1, r.2, r.3]))});
            return state.last.clone();
        }
        let monitors = win32.monitors();
        // Physical pixels: keep the panel's CSS width constant across display scaling.
        let width = if panel.is_some() {
            crate::pyjson::round_int(panel_width as f64 * win32.scale(panel)) as i32
        } else { panel_width };
        let placement = if monitors.is_empty() { None } else { dock_placement(game_rect, &monitors, width).ok() };
        let wanted_layer = placement.map(|p| layer(p.4));
        // The layer is set once per mode: a panel the user raised over the game stays up
        // until they click the game again. A minimised panel is left alone: the user
        // restores it from the taskbar.
        if let (Some(c), Some(p)) = (current, placement)
            && (wanted_layer != state.layer || c != (p.0, p.1, p.0 + p.2, p.1 + p.3)) {
            let panel = panel.unwrap();
            win32.place(panel, p.0, p.1, p.2, p.3, wanted_layer.unwrap());
            if wanted_layer == Some("bottom") {
                win32.hand_back(panel, game);
            }
            state.layer = wanted_layer;
            current = win32.rect(Some(panel));
        }
        if panel.is_some() {
            state.placed = current;
        }
        state.last = json!({"panel": panel.is_some(), "game": game_rect.is_some(), "mode": placement.map(|p| p.4),
                            "rect": placement.map(|p| json!([p.0, p.1, p.2, p.3]))});
        state.last.clone()
    }

    /// One follower per process, however often the panel is (re)opened.
    pub fn start(&self) {
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let (state, stop, interval, width) = (Arc::clone(&self.state), Arc::clone(&self.stop), self.interval, self.width);
        *thread = Some(std::thread::Builder::new().name("side-panel-dock".into()).spawn(move || {
            {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                #[cfg(windows)]
                if state.win32.is_none() {
                    state.win32 = Some(Box::new(Win32));
                }
                if let Some(win32) = &state.win32 {
                    win32.per_monitor_dpi();
                }
            }
            while !stop.wait(Some(interval)) {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                if state.win32.is_some() {
                    Self::tick_state(&mut state, width);
                }
            }
        }).expect("spawn dock follower"));
    }

    pub fn stop(&self, timeout: f64) {
        self.stop.set();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout.max(0.));
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        while thread.as_ref().is_some_and(|t| !t.is_finished()) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if thread.as_ref().is_some_and(|t| t.is_finished()) {
            let _ = thread.take().unwrap().join();
        }
    }

    pub fn thread_alive(&self) -> bool {
        self.thread.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|t| !t.is_finished())
    }
}
