//! Windows client capture with separate observation and action backends (`native_capture.py`).
//!
//! The GDI backend copies pixels presently visible on the desktop. Foreground checks
//! reduce accidental capture of another application but cannot detect every
//! always-on-top overlay, compositor race, occlusion, or unsupported GPU surface.
//! Read-only observers may explicitly use exact-HWND Windows Graphics Capture
//! (`window_capture`). The visible-client GDI backend and its occlusion guards remain
//! the action default.
//!
//! Deviation: Python's sampled points were a `set`, so which covered point an
//! occlusion error names followed CPython's hash order; here the points are checked
//! corners first (top-left, top-right, bottom-left, bottom-right, centre). The message
//! format is unchanged.

use crate::input::ValueError;
use crate::sync::Event;
use image::RgbImage;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static SESSION_EPOCHS: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCaptureError(pub String);

impl std::fmt::Display for NativeCaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NativeCaptureError {}

fn error(message: impl Into<String>) -> NativeCaptureError {
    NativeCaptureError(message.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WindowGeometry {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub client_size: (i32, i32),
    pub screen_origin: (i32, i32),
}

impl WindowGeometry {
    pub fn new(hwnd: isize, pid: u32, title: &str, client_size: (i32, i32), screen_origin: (i32, i32)) -> Self {
        WindowGeometry { hwnd, pid, title: title.into(), client_size, screen_origin }
    }

    /// `artifacts.plain(geometry)`.
    pub fn to_value(&self) -> Value {
        json!({"hwnd": self.hwnd, "pid": self.pid, "title": self.title,
               "client_size": [self.client_size.0, self.client_size.1],
               "screen_origin": [self.screen_origin.0, self.screen_origin.1]})
    }

    /// Title text may change without changing pixel coordinates or process identity.
    pub fn coordinate_signature(&self) -> (isize, u32, (i32, i32), (i32, i32)) {
        (self.hwnd, self.pid, self.client_size, self.screen_origin)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeFrame {
    pub acquisition_sequence: u64,
    pub session_epoch: u64,
    pub layout: String,
    pub acquired_at: f64,
    pub width: u32,
    pub height: u32,
    pub rgb: Arc<[u8]>,
    pub geometry: WindowGeometry,
    pub source_id: String,
    pub capture_started_at: Option<f64>,
    pub capture_completed_at: Option<f64>,
    pub frame_produced_at: Option<f64>,
}

impl NativeFrame {
    /// A frame with Python's defaults (`native-visible-client`, no capture timings).
    pub fn new(acquisition_sequence: u64, session_epoch: u64, layout: &str, acquired_at: f64, width: u32, height: u32,
               rgb: impl Into<Arc<[u8]>>, geometry: WindowGeometry) -> Result<Self, ValueError> {
        NativeFrame {
            acquisition_sequence, session_epoch, layout: layout.into(), acquired_at, width, height, rgb: rgb.into(),
            geometry, source_id: "native-visible-client".into(),
            capture_started_at: None, capture_completed_at: None, frame_produced_at: None,
        }.validate()
    }

    /// Python's `__post_init__` checks; call after changing fields.
    pub fn validate(self) -> Result<Self, ValueError> {
        if self.width < 1 || self.height < 1 {
            return Err(ValueError("Native frame dimensions must be positive".into()));
        }
        if self.rgb.len() != self.width as usize * self.height as usize * 3 {
            return Err(ValueError("Native frame RGB byte count does not match dimensions".into()));
        }
        if self.geometry.client_size != (self.width as i32, self.height as i32) {
            return Err(ValueError("Native frame dimensions do not match window geometry".into()));
        }
        if !self.acquired_at.is_finite() {
            return Err(ValueError("Native acquisition timestamp must be finite".into()));
        }
        Ok(self)
    }

    pub fn frame_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// A fresh mutable image; the shared pixel bytes stay intact.
    pub fn to_image(&self) -> RgbImage {
        RgbImage::from_raw(self.width, self.height, self.rgb.to_vec()).expect("validated frame size")
    }
}

#[cfg(windows)]
pub use win32::Win32;
#[cfg(windows)]
pub(crate) use win32::hwnd as hwnd_handle;

/// The title of a top-level window (empty when it has none).
#[cfg(windows)]
pub fn window_title_of(hwnd: isize) -> String {
    win32::window_title(win32::hwnd(hwnd))
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC, HGDIOBJ, ReleaseDC, ROP_CODE,
        SelectObject,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
                                            QueryFullProcessImageNameW};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SW_SHOWMINNOACTIVE,
        SYSTEM_METRICS_INDEX, ShowWindow, WindowFromPoint,
    };
    use windows::core::PWSTR;

    pub(crate) fn hwnd(value: isize) -> HWND {
        HWND(value as *mut core::ffi::c_void)
    }

    pub(crate) fn window_title(window: HWND) -> String {
        // SAFETY: reads the window text into a buffer of the reported length.
        unsafe {
            let length = GetWindowTextLengthW(window);
            let mut buffer = vec![0u16; (length + 1).max(1) as usize];
            if length > 0 {
                let copied = GetWindowTextW(window, &mut buffer);
                buffer.truncate(copied.max(0) as usize);
            } else {
                buffer.clear();
            }
            String::from_utf16_lossy(&buffer)
        }
    }

    /// The user32/gdi32/kernel32 calls (`_Win32`).
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Win32;

    impl Win32 {
        /// Run `body` in the thread-local Per-Monitor-V2 DPI context, then restore it.
        /// Physical client-to-screen coordinates and desktop bitmap pixels must share a
        /// DPI coordinate space.
        pub fn dpi_context<R>(&self, body: impl FnOnce() -> Result<R, NativeCaptureError>)
            -> Result<R, NativeCaptureError> {
            // SAFETY: thread-local, reversible user32 call.
            let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(-4isize as *mut _)) };
            if previous.0.is_null() {
                return Err(error("Cannot establish Per-Monitor-V2 thread DPI context"));
            }
            let result = body();
            // SAFETY: restores the previous context on the same thread.
            let restored = unsafe { SetThreadDpiAwarenessContext(previous) };
            if restored.0.is_null() {
                return Err(error("Cannot restore thread DPI context"));
            }
            result
        }

        pub fn inspect_window(&self, handle: isize, expected_pid: Option<u32>) -> Result<WindowGeometry, NativeCaptureError> {
            if handle <= 0 {
                return Err(error("A positive explicit window handle is required"));
            }
            let window = hwnd(handle);
            // SAFETY: user32 queries on a handle they validate themselves.
            unsafe {
                if !IsWindow(Some(window)).as_bool() {
                    return Err(error("Target window is no longer alive"));
                }
                if !IsWindowVisible(window).as_bool() {
                    return Err(error("Target window is not visible"));
                }
                if IsIconic(window).as_bool() {
                    return Err(error("Target window is minimized"));
                }
                let mut pid = 0u32;
                if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 || pid == 0 {
                    return Err(error("Cannot read target window process identity"));
                }
                if expected_pid.is_some_and(|expected| expected != pid) {
                    return Err(error("Target window process identity changed"));
                }
                let mut rectangle = RECT::default();
                if GetClientRect(window, &mut rectangle).is_err() {
                    return Err(error("Cannot read target client rectangle"));
                }
                let size = (rectangle.right - rectangle.left, rectangle.bottom - rectangle.top);
                if size.0.min(size.1) <= 0 {
                    return Err(error("Target window has an empty client rectangle"));
                }
                let mut origin = POINT::default();
                if !ClientToScreen(window, &mut origin).as_bool() {
                    return Err(error("Cannot locate target client rectangle on screen"));
                }
                Ok(WindowGeometry { hwnd: handle, pid, title: window_title(window), client_size: size,
                                    screen_origin: (origin.x, origin.y) })
            }
        }

        pub fn foreground_hwnd(&self) -> isize {
            // SAFETY: plain user32 query.
            unsafe { GetForegroundWindow().0 as isize }
        }

        fn root_at(point: (i32, i32)) -> Option<HWND> {
            // SAFETY: plain user32 queries; null results are handled.
            unsafe {
                let hit = WindowFromPoint(POINT { x: point.0, y: point.1 });
                if hit.0.is_null() {
                    return None;
                }
                let root = GetAncestor(hit, GA_ROOT);
                if root.0.is_null() { None } else { Some(root) }
            }
        }

        /// Sparse checks catch common overlapping windows, not every overlay or
        /// compositor condition. The resulting image still needs recognition.
        pub fn ensure_unoccluded(&self, geometry: &WindowGeometry) -> Result<(), NativeCaptureError> {
            let (x, y) = geometry.screen_origin;
            for (px, py) in sampled_points(geometry) {
                let root = Self::root_at((px, py));
                if root.map(|r| r.0 as isize) != Some(geometry.hwnd) {
                    // Named, so the player can find it: live, a farm start waited on "something".
                    let title = root.map(window_title).unwrap_or_default();
                    let title = if title.is_empty() { "an untitled window".to_string() } else { title };
                    return Err(error(format!("Target client rectangle is occluded at a sampled point ({}, {}) by '{}'",
                                             px - x, py - y, title)));
                }
            }
            Ok(())
        }

        fn program(window: HWND) -> String {
            // SAFETY: process queries with a handle closed below; failures yield "".
            unsafe {
                let mut pid = 0u32;
                if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 || pid == 0 {
                    return String::new();
                }
                let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
                let mut buffer = vec![0u16; 1024];
                let mut size = buffer.len() as u32;
                let named = QueryFullProcessImageNameW(process, PROCESS_NAME_FORMAT(0), PWSTR(buffer.as_mut_ptr()), &mut size);
                let _ = CloseHandle(process);
                if named.is_err() {
                    return String::new();
                }
                let path = String::from_utf16_lossy(&buffer[..size as usize]);
                path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
            }
        }

        /// Minimize, without taking focus, windows of `programs` covering a sampled point
        /// of the game. Live 2026-11-26: RustDesk's always-on-top connection panel sat
        /// over the game's top-right corner, and every start waited on it until it
        /// expired. Its own minimize keeps the session. Other windows still block.
        pub fn minimize_covering(&self, geometry: &WindowGeometry, programs: &[&str]) -> Vec<String> {
            let mut names = Vec::new();
            for point in sampled_points(geometry) {
                if let Some(root) = Self::root_at(point)
                    && root.0 as isize != geometry.hwnd && programs.contains(&Self::program(root).as_str()) {
                    // SAFETY: minimizes a top-level window without activating it.
                    unsafe {
                        let _ = ShowWindow(root, SW_SHOWMINNOACTIVE);
                    }
                    names.push(window_title(root));
                }
            }
            names
        }

        pub fn capture_rgb(&self, geometry: &WindowGeometry) -> Result<Vec<u8>, NativeCaptureError> {
            let (width, height) = geometry.client_size;
            let (x, y) = geometry.screen_origin;
            // SAFETY: plain metric queries.
            let metric = |index| unsafe { GetSystemMetrics(SYSTEM_METRICS_INDEX(index)) };
            let (vx, vy, vw, vh) = (metric(76), metric(77), metric(78), metric(79));
            if !(vx <= x && vy <= y && x + width <= vx + vw && y + height <= vy + vh) {
                return Err(error("Target client rectangle extends outside the virtual desktop"));
            }
            let mut screen = HDC::default();
            let mut memory = HDC::default();
            let mut bitmap = HBITMAP::default();
            let mut selected: Option<HGDIOBJ> = None;
            let invalid = |object: HGDIOBJ| object.0.is_null() || object.0 as isize == -1;
            // SAFETY: GDI objects created here are released in the cleanup below.
            let result = unsafe {
                (|| {
                    screen = GetDC(None);
                    if screen.0.is_null() {
                        return Err(error("GetDC failed"));
                    }
                    memory = CreateCompatibleDC(Some(screen));
                    if memory.0.is_null() {
                        return Err(error("CreateCompatibleDC failed"));
                    }
                    bitmap = CreateCompatibleBitmap(screen, width, height);
                    if bitmap.0.is_null() {
                        return Err(error("CreateCompatibleBitmap failed"));
                    }
                    let old = SelectObject(memory, bitmap.into());
                    if invalid(old) {
                        return Err(error("SelectObject failed"));
                    }
                    selected = Some(old);
                    // SRCCOPY | CAPTUREBLT includes visible layered overlays; it cannot remove
                    // occluding windows or recover an obscured application's pixels.
                    if BitBlt(memory, 0, 0, width, height, Some(screen), x, y, ROP_CODE(0x40CC0020)).is_err() {
                        return Err(error("BitBlt failed"));
                    }
                    // GetDIBits requires its bitmap to be unselected from a DC.
                    let restored = SelectObject(memory, old);
                    if invalid(restored) {
                        return Err(error("Cannot restore selected GDI object"));
                    }
                    selected = None;
                    let mut info = BITMAPINFO::default();
                    info.bmiHeader = BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height,
                        biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: (width * height * 4) as u32,
                        ..Default::default()
                    };
                    let mut pixels = vec![0u8; (width * height * 4) as usize];
                    if GetDIBits(memory, bitmap, 0, height as u32, Some(pixels.as_mut_ptr().cast()), &mut info,
                                 DIB_RGB_COLORS) != height {
                        return Err(error("GetDIBits returned incomplete pixels"));
                    }
                    Ok(bgrx_to_rgb(&pixels))
                })()
            };
            // SAFETY: releases exactly the GDI objects created above.
            unsafe {
                if let Some(old) = selected
                    && !memory.0.is_null() && invalid(SelectObject(memory, old)) {
                    // A bitmap cannot be deleted while selected. Destroying its DC
                    // releases that selection before deleting the bitmap.
                    let _ = DeleteDC(memory);
                    memory = HDC::default();
                }
                if !bitmap.0.is_null() {
                    let _ = DeleteObject(bitmap.into());
                }
                if !memory.0.is_null() {
                    let _ = DeleteDC(memory);
                }
                if !screen.0.is_null() {
                    ReleaseDC(None, screen);
                }
            }
            result
        }
    }
}

/// Packed 4-byte BGRX/BGRA pixels as RGB bytes.
pub fn bgrx_to_rgb(pixels: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
    for pixel in pixels.chunks_exact(4) {
        rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    rgb
}

/// The client corners and centre, in screen coordinates.
pub fn sampled_points(geometry: &WindowGeometry) -> Vec<(i32, i32)> {
    let (width, height) = geometry.client_size;
    let (x, y) = geometry.screen_origin;
    let mut points = Vec::new();
    for point in [(x, y), (x + width - 1, y), (x, y + height - 1), (x + width - 1, y + height - 1),
                  (x + width / 2, y + height / 2)] {
        if !points.contains(&point) {
            points.push(point);
        }
    }
    points
}

#[cfg(windows)]
pub fn inspect_window(hwnd: isize, expected_pid: Option<u32>) -> Result<WindowGeometry, NativeCaptureError> {
    let api = Win32;
    api.dpi_context(|| api.inspect_window(hwnd, expected_pid))
}

#[cfg(windows)]
struct CaptureState {
    window_capture: Option<crate::window_capture::WindowCapture>,
    sequence: u64,
    epoch: u64,
    invalid_reason: Option<String>,
    closed: bool,
}

/// Explicit HWND/PID target; the first guard failure permanently ends this session.
///
/// Moving, resizing, losing foreground, becoming minimized, or changing process
/// identity requires constructing a new NativeCapture after inspecting the target.
/// No focus stealing, window selection, background retries, or automatic rebinding.
/// Explicit background_window capture is read-only and tolerates desktop overlays;
/// its source frame time, process identity, and client geometry remain guarded.
#[cfg(windows)]
pub struct NativeCapture {
    api: Win32,
    pub geometry: WindowGeometry,
    pub require_foreground: bool,
    pub background_window: bool,
    pub layout: String,
    state: Mutex<CaptureState>,
}

#[cfg(windows)]
impl NativeCapture {
    pub fn new(hwnd: isize, pid: u32, require_foreground: bool, layout: &str, background_window: bool)
        -> Result<Self, NativeCaptureError> {
        if pid == 0 {
            return Err(error("A positive explicit process ID is required"));
        }
        if layout.trim().is_empty() || layout.chars().count() > 128 {
            return Err(error("An explicit nonempty layout name of at most 128 characters is required"));
        }
        if background_window && require_foreground {
            return Err(error("Background window capture is restricted to read-only observation"));
        }
        let api = Win32;
        let geometry = api.dpi_context(|| api.inspect_window(hwnd, Some(pid)))?;
        Ok(NativeCapture {
            api, geometry, require_foreground, background_window, layout: layout.into(),
            state: Mutex::new(CaptureState { window_capture: None, sequence: 0,
                epoch: SESSION_EPOCHS.fetch_add(1, Ordering::SeqCst), invalid_reason: None, closed: false }),
        })
    }

    /// Python's defaults: foreground required, layout `native-client-rgb`, visible-client GDI.
    pub fn foreground(hwnd: isize, pid: u32) -> Result<Self, NativeCaptureError> {
        Self::new(hwnd, pid, true, "native-client-rgb", false)
    }

    pub fn capture(&self) -> Result<NativeFrame, NativeCaptureError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(error("Native capture is closed"));
        }
        if let Some(reason) = &state.invalid_reason {
            return Err(error(format!("Native capture session invalidated: {reason}")));
        }
        let attempt = self.api.dpi_context(|| {
            let geometry = self.guard()?;
            let acquired_at = crate::clock::monotonic();
            let (pixels, produced_at) = if self.background_window {
                if state.window_capture.is_none() {
                    state.window_capture = Some(crate::window_capture::WindowCapture::new(&geometry, 3.)?);
                }
                let (pixels, produced_at) = state.window_capture.as_mut().unwrap().capture()?;
                (pixels, Some(produced_at))
            } else {
                (self.api.capture_rgb(&geometry)?, None)
            };
            self.guard()?;
            Ok((geometry, acquired_at, pixels, produced_at))
        });
        match attempt {
            Ok((geometry, acquired_at, pixels, produced_at)) => {
                state.sequence += 1;
                let (width, height) = geometry.client_size;
                NativeFrame {
                    acquisition_sequence: state.sequence, session_epoch: state.epoch, layout: self.layout.clone(),
                    acquired_at: produced_at.unwrap_or(acquired_at), width: width as u32, height: height as u32,
                    rgb: pixels.into(), geometry,
                    source_id: if self.background_window { "native-window-graphics-capture" } else { "native-visible-client" }.into(),
                    capture_started_at: Some(acquired_at), capture_completed_at: Some(crate::clock::monotonic()),
                    frame_produced_at: produced_at,
                }.validate().map_err(|e| error(e.0))
            }
            Err(failure) => {
                state.invalid_reason = Some(failure.0.clone());
                state.epoch += 1;
                if let Some(capture) = state.window_capture.as_mut() {
                    capture.close();
                }
                Err(failure)
            }
        }
    }

    fn guard(&self) -> Result<WindowGeometry, NativeCaptureError> {
        let geometry = self.api.inspect_window(self.geometry.hwnd, Some(self.geometry.pid))?;
        if geometry.coordinate_signature() != self.geometry.coordinate_signature() {
            return Err(error("Target client geometry changed; capture session invalidated"));
        }
        if self.require_foreground && self.api.foreground_hwnd() != self.geometry.hwnd {
            return Err(error("Target window is not foreground"));
        }
        if !self.background_window {
            self.api.ensure_unoccluded(&geometry)?;
        }
        Ok(geometry)
    }

    pub fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        if let Some(capture) = state.window_capture.as_mut() {
            capture.close();
        }
    }
}

/// Cancellable paced captures for the independent RecognitionWorker.
#[cfg(windows)]
pub struct NativeSource {
    pub capture: NativeCapture,
    pub interval: f64,
    previous_at: Option<f64>,
}

#[cfg(windows)]
impl NativeSource {
    pub fn new(capture: NativeCapture, interval: f64) -> Result<Self, ValueError> {
        if !interval.is_finite() || interval <= 0. {
            return Err(ValueError("Native capture interval must be finite and positive".into()));
        }
        Ok(NativeSource { capture, interval, previous_at: None })
    }

    pub fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Arc<NativeFrame>>, NativeCaptureError> {
        if stop_event.is_set() {
            return Ok(None);
        }
        if let Some(previous) = self.previous_at {
            let remaining = (previous + self.interval - crate::clock::monotonic()).max(0.);
            if stop_event.wait(Some(remaining)) {
                return Ok(None);
            }
        }
        if stop_event.is_set() {
            return Ok(None);
        }
        let sample = self.capture.capture()?;
        self.previous_at = Some(sample.acquired_at);
        Ok(Some(Arc::new(sample)))
    }

    pub fn close(&self) {
        self.capture.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_checks_match_python_post_init() {
        let geometry = WindowGeometry::new(17, 42, "fixture", (4, 3), (0, 0));
        let frame = NativeFrame::new(1, 1, "layout", 1.5, 4, 3, vec![7u8; 36], geometry.clone()).unwrap();
        assert_eq!(frame.frame_size(), (4, 3));
        assert_eq!(frame.to_image().get_pixel(3, 2).0, [7, 7, 7]);
        let cases = [
            (NativeFrame::new(1, 1, "l", 1., 0, 3, vec![], geometry.clone()), "Native frame dimensions must be positive"),
            (NativeFrame::new(1, 1, "l", 1., 4, 3, vec![0; 35], geometry.clone()), "Native frame RGB byte count does not match dimensions"),
            (NativeFrame::new(1, 1, "l", 1., 3, 4, vec![0; 36], geometry.clone()), "Native frame dimensions do not match window geometry"),
            (NativeFrame::new(1, 1, "l", f64::NAN, 4, 3, vec![0; 36], geometry.clone()), "Native acquisition timestamp must be finite"),
        ];
        for (result, message) in cases {
            assert_eq!(result.unwrap_err().0, message);
        }
        assert_eq!(crate::pyjson::dumps(&geometry.to_value(), crate::pyjson::API).unwrap(),
                   "{\"hwnd\": 17, \"pid\": 42, \"title\": \"fixture\", \"client_size\": [4, 3], \"screen_origin\": [0, 0]}");
    }

    #[test]
    fn sampled_points_are_corners_and_centre_without_duplicates() {
        assert_eq!(sampled_points(&WindowGeometry::new(1, 2, "", (10, 6), (100, 50))),
                   [(100, 50), (109, 50), (100, 55), (109, 55), (105, 53)]);
        assert_eq!(sampled_points(&WindowGeometry::new(1, 2, "", (1, 1), (0, 0))), [(0, 0)]);
        assert_eq!(bgrx_to_rgb(&[1, 2, 3, 0, 4, 5, 6, 255]), [3, 2, 1, 6, 5, 4]);
    }
}
