//! Native capture and input guards on windows this test creates. Never the game, and no
//! input is sent: the input checks stop at the guards because the test window is never
//! the foreground window.
#![cfg(windows)]

#[path = "support/owned_window.rs"]
mod owned_window;

use bsgo::input::{BackendOptions, Context, RecordingInputBackend};
use bsgo::native_capture::{NativeCapture, inspect_window};
use bsgo::native_input::{DispatcherOptions, NativeApi, NativeInputDispatcher, Win32Api};
use owned_window::{OwnedWindow, SCREEN, pattern_mismatch};
use std::sync::Arc;


fn screen() -> std::sync::MutexGuard<'static, ()> {
    SCREEN.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn inspected_geometry_names_the_owned_window_and_refuses_other_identities() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo inspect test", (120, 140), (360, 260));
    let geometry = inspect_window(window.hwnd, Some(window.pid)).unwrap();
    assert_eq!((geometry.hwnd, geometry.pid, geometry.title.as_str()), (window.hwnd, window.pid, window.title.as_str()));
    assert!(geometry.client_size.0 > 100 && geometry.client_size.1 > 100);
    assert_eq!(inspect_window(0, None).unwrap_err().0, "A positive explicit window handle is required");
    assert_eq!(inspect_window(window.hwnd, Some(window.pid + 1)).unwrap_err().0, "Target window process identity changed");
    let hwnd = window.hwnd;
    drop(window);
    assert_eq!(inspect_window(hwnd, None).unwrap_err().0, "Target window is no longer alive");
}

#[test]
fn visible_client_capture_copies_the_owned_windows_exact_pixels() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo gdi test", (130, 150), (300, 220));
    let capture = NativeCapture::new(window.hwnd, window.pid, false, "native-client-rgb", false).unwrap();
    let first = capture.capture().unwrap();
    let second = capture.capture().unwrap();
    assert_eq!(first.geometry.client_size, (first.width as i32, first.height as i32));
    assert_eq!(pattern_mismatch(&first.rgb, first.geometry.client_size), None);
    assert_eq!((first.source_id.as_str(), first.acquisition_sequence, second.acquisition_sequence),
               ("native-visible-client", 1, 2));
    assert_eq!(first.session_epoch, second.session_epoch);
    assert_eq!(first.frame_produced_at, None);
    assert_eq!(Some(first.acquired_at), first.capture_started_at);
    assert!(first.capture_completed_at.unwrap() >= first.acquired_at);
}

#[test]
fn foreground_capture_of_a_background_window_ends_the_session() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo foreground test", (140, 160), (300, 220));
    let capture = NativeCapture::foreground(window.hwnd, window.pid).unwrap();
    assert_eq!(capture.capture().unwrap_err().0, "Target window is not foreground");
    assert_eq!(capture.capture().unwrap_err().0, "Native capture session invalidated: Target window is not foreground");
    capture.close();
    assert_eq!(capture.capture().unwrap_err().0, "Native capture is closed");
}

#[test]
fn a_covering_window_is_named_and_a_moved_window_invalidates_the_session() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo covered test", (150, 170), (300, 220));
    let capture = NativeCapture::new(window.hwnd, window.pid, false, "native-client-rgb", false).unwrap();
    {
        // Opened later and topmost, so it sits over the target's top-left corner.
        let _cover = OwnedWindow::open("bsgo cover", (100, 120), (200, 200));
        assert_eq!(capture.capture().unwrap_err().0,
                   "Target client rectangle is occluded at a sampled point (0, 0) by 'bsgo cover'");
    }
    let moved = NativeCapture::new(window.hwnd, window.pid, false, "native-client-rgb", false).unwrap();
    window.move_to((180, 190));
    assert_eq!(moved.capture().unwrap_err().0, "Target client geometry changed; capture session invalidated");
}

#[test]
fn window_graphics_capture_reads_the_exact_window_even_when_covered() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo wgc test", (160, 180), (320, 240));
    let capture = NativeCapture::new(window.hwnd, window.pid, false, "native-client-rgb", true).unwrap();
    let first = capture.capture().unwrap();
    assert_eq!(first.source_id, "native-window-graphics-capture");
    assert_eq!(pattern_mismatch(&first.rgb, first.geometry.client_size), None);
    assert_eq!(first.frame_produced_at, Some(first.acquired_at));
    assert!(bsgo::clock::monotonic() - first.acquired_at < 1.);
    let _cover = OwnedWindow::open("bsgo wgc cover", (100, 120), (250, 250));
    let second = capture.capture().unwrap();
    assert_eq!(&second.rgb[..], &first.rgb[..]);
    assert!(second.frame_produced_at > first.frame_produced_at);
    assert_eq!(second.acquisition_sequence, 2);
    capture.close();
    assert_eq!(capture.capture().unwrap_err().0, "Native capture is closed");
}

#[test]
fn real_input_guards_refuse_a_background_window_before_any_send() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo input guard test", (170, 200), (300, 220));
    let api = Arc::new(Win32Api::new().unwrap());
    let status = api.inspect(window.hwnd).unwrap();
    assert!(status.alive && status.visible && !status.minimized);
    assert_eq!(status.pid, window.pid);
    assert_ne!(status.foreground, window.hwnd);
    assert_eq!(api.scan_code("PageUp", window.hwnd), Ok((0x49, false)));
    assert_eq!(api.scan_code("PageDown", window.hwnd), Ok((0x51, false)));
    assert_eq!(api.window_at((status.screen_origin.0 + 5, status.screen_origin.1 + 5)), (window.hwnd, window.pid));
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        width: status.client_size.0 as i64, height: status.client_size.1 as i64, ..Default::default()
    }).unwrap());
    let dispatcher = NativeInputDispatcher::new(Arc::clone(&backend), window.hwnd, window.pid, status.client_size,
        status.screen_origin, DispatcherOptions { api: Some(api), ..Default::default() }).unwrap();
    backend.press_key("A", &Context::default()).unwrap();
    let action = backend.get_action(Some(0.)).unwrap().unwrap();
    let delivery = dispatcher.dispatch(&action);
    assert_eq!((delivery.outcome.as_str(), delivery.reason.as_str(), delivery.inserted_count),
               ("failed", "target is not the exact foreground window", 0));
    assert!(backend.canceled());
}

#[test]
fn dock_win32_finds_measures_and_places_only_the_owned_window() {
    use bsgo::dock_window::{DockWin32, WS_EX_NOACTIVATE, Win32};
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW};
    let _screen = screen();
    let window = OwnedWindow::open("bsgo dock test", (200, 210), (300, 220));
    let mut win32 = Win32;
    let previous = win32.per_monitor_dpi();
    assert_eq!(win32.find("bsgo dock test"), Some(window.hwnd));
    assert_eq!(win32.find("bsgo dock test that does not exist"), None);
    assert_eq!(win32.rect(Some(window.hwnd)), Some((200, 210, 500, 430)));
    assert_eq!(win32.rect(None), None);
    let monitors = win32.monitors();
    assert!(!monitors.is_empty() && monitors.iter().all(|m| m.2 > m.0 && m.3 > m.1), "{monitors:?}");
    assert!(win32.scale(Some(window.hwnd)) >= 1.);
    assert_eq!(win32.scale(None), 1.);
    let style = || unsafe { GetWindowLongPtrW(window.handle(), GWL_EXSTYLE) };
    assert!(win32.place(window.hwnd, 240, 250, 320, 200, "normal"));
    assert_eq!((win32.rect(Some(window.hwnd)), style() & WS_EX_NOACTIVATE), (Some((240, 250, 560, 450)), 0));
    assert!(win32.place(window.hwnd, 260, 270, 300, 220, "topmost"));
    assert_eq!((win32.rect(Some(window.hwnd)), style() & WS_EX_NOACTIVATE), (Some((260, 270, 560, 490)), WS_EX_NOACTIVATE));
    // The panel is not the foreground window, so focus is never handed (and no Alt tap is sent).
    assert_ne!(unsafe { GetForegroundWindow() }.0 as isize, window.hwnd);
    assert!(!win32.hand_back(window.hwnd, Some(window.hwnd)));
    assert!(!win32.hand_back(window.hwnd, None));
    win32.restore_dpi(previous);
    let hwnd = window.hwnd;
    drop(window);
    assert_eq!(win32.rect(Some(hwnd)), None);
}
