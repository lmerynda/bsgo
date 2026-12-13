//! A window this test process owns, painted with four known colours: the only target
//! native tests capture or inspect. It never takes focus and is closed on drop.

use std::sync::{Mutex, MutexGuard};
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{UpdateWindow, BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
                                    PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR};

/// Tests that put windows on screen run one at a time, so their windows never overlap: within
/// this process (`SCREEN`) and across processes, because other checkouts' test runs share the
/// desktop (an exclusive lock on one file in the temp folder; the OS frees it if a run dies).
static SCREEN: Mutex<()> = Mutex::new(());

pub struct ScreenGuard {
    _local: MutexGuard<'static, ()>,
    _file: std::fs::File,
}

pub fn screen() -> ScreenGuard {
    let local = SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true)
        .open(std::env::temp_dir().join("bsgo-dashboard-test-screen.lock")).expect("test screen lock file");
    file.lock().expect("test screen lock");
    ScreenGuard { _local: local, _file: file }
}

pub const COLOURS: [[u8; 3]; 4] = [[200, 30, 40], [20, 180, 60], [30, 60, 220], [240, 220, 10]];

/// The colour the window paints at client point (x, y) of a client of `size`.
pub fn expected_pixel(size: (i32, i32), x: i32, y: i32) -> [u8; 3] {
    COLOURS[(if y >= size.1 / 2 { 2 } else { 0 }) + (if x >= size.0 / 2 { 1 } else { 0 })]
}

pub fn expected_rgb(size: (i32, i32)) -> Vec<u8> {
    (0..size.1).flat_map(|y| (0..size.0).flat_map(move |x| expected_pixel(size, x, y))).collect()
}

extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: standard window-procedure calls on our own window.
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                let mut client = RECT::default();
                let _ = GetClientRect(window, &mut client);
                let (mid_x, mid_y) = (client.right / 2, client.bottom / 2);
                let areas = [RECT { left: 0, top: 0, right: mid_x, bottom: mid_y },
                             RECT { left: mid_x, top: 0, right: client.right, bottom: mid_y },
                             RECT { left: 0, top: mid_y, right: mid_x, bottom: client.bottom },
                             RECT { left: mid_x, top: mid_y, right: client.right, bottom: client.bottom }];
                for (area, [r, g, b]) in areas.iter().zip(COLOURS) {
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16));
                    FillRect(dc, area, brush);
                    let _ = DeleteObject(brush.into());
                }
                let _ = EndPaint(window, &paint);
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = InvalidateRect(Some(window), None, false);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

pub struct OwnedWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    thread: Option<JoinHandle<()>>,
}

impl OwnedWindow {
    /// A captioned, topmost, never-activated window whose client area is painted in four
    /// quadrants and repainted every 50 ms (so window capture sees fresh frames).
    pub fn open(title: &str, position: (i32, i32), size: (i32, i32)) -> OwnedWindow {
        let (sender, receiver) = channel();
        let name = title.to_string();
        let thread = std::thread::spawn(move || {
            // SAFETY: creates and pumps a window owned by this thread.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let instance = GetModuleHandleW(None).unwrap();
                let class = HSTRING::from(format!("bsgo-test-{name}"));
                let description = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(procedure),
                    hInstance: instance.into(), lpszClassName: PCWSTR(class.as_ptr()),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default()
                };
                RegisterClassExW(&description);
                let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, &class,
                    &HSTRING::from(name.as_str()), WS_CAPTION | WS_SYSMENU, position.0, position.1, size.0, size.1,
                    None, None, Some(instance.into()), None).unwrap();
                // Square corners: Windows 11 rounds the bottom client corners otherwise.
                let corners = windows::Win32::Graphics::Dwm::DWMWCP_DONOTROUND;
                let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(window,
                    windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as *const core::ffi::c_void, 4);
                let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                let _ = UpdateWindow(window);
                SetTimer(Some(window), 1, 50, None);
                sender.send(window.0 as isize).unwrap();
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                let _ = UnregisterClassW(&class, Some(instance.into()));
            }
        });
        let hwnd = receiver.recv().unwrap();
        // Let DWM compose the first painted frame.
        std::thread::sleep(std::time::Duration::from_millis(300));
        OwnedWindow { hwnd, pid: std::process::id(), title: title.into(), thread: Some(thread) }
    }

    pub fn handle(&self) -> HWND {
        HWND(self.hwnd as *mut core::ffi::c_void)
    }

    /// Move the window (its client follows), without activating it.
    pub fn move_to(&self, position: (i32, i32)) {
        // SAFETY: repositions our own window.
        unsafe {
            SetWindowPos(self.handle(), None, position.0, position.1, 0, 0,
                         SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // SAFETY: asks our own window to close; its thread then leaves the message loop.
        unsafe {
            let _ = PostMessageW(Some(self.handle()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// None when `rgb` is exactly the painted pattern; otherwise where it first differs.
pub fn pattern_mismatch(rgb: &[u8], size: (i32, i32)) -> Option<String> {
    let expected = expected_rgb(size);
    if rgb.len() != expected.len() {
        return Some(format!("{} bytes for a {size:?} client", rgb.len()));
    }
    let wrong: Vec<usize> = (0..rgb.len() / 3).filter(|i| rgb[i * 3..i * 3 + 3] != expected[i * 3..i * 3 + 3]).collect();
    wrong.first().map(|&i| {
        let (x, y) = (i as i32 % size.0, i as i32 / size.0);
        format!("{} of {} pixels differ; first at ({x}, {y}): {:?} not {:?}", wrong.len(), rgb.len() / 3,
                &rgb[i * 3..i * 3 + 3], expected_pixel(size, x, y))
    })
}
