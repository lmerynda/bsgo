//! A connection's capture runs on its own thread, and a reconnect (a fitted or restarted game
//! window) captures on a new one. Alone in its file: another test's capture thread would keep
//! Windows' capture library loaded and hide the crash.
#![cfg(windows)]

#[allow(dead_code)]
#[path = "support/owned_window.rs"]
mod owned_window;

use bsgo::native_capture::inspect_window;
use bsgo::window_capture::WindowCapture;
use owned_window::{OwnedWindow, screen};
use std::time::Duration;

/// Live 2026-12-13 to 2026-12-20: the dashboard died 13 times with an access violation, after
/// `wingman fit` or a game restart. The capture thread's exit ended the process's last COM
/// apartment, which unloaded GraphicsCapture.dll 0.6-1.4 s later, under the library's own thread
/// and under the factory the next connection calls. Frames are not read: on a loaded machine they
/// arrive too old, which is not what this is about.
#[test]
fn a_window_is_captured_again_after_the_first_capture_thread_has_ended() {
    let _screen = screen();
    let window = OwnedWindow::open("bsgo reattach test", (160, 180), (320, 240));
    let geometry = inspect_window(window.hwnd, Some(window.pid)).unwrap();
    for _connection in 0..3 {
        let geometry = geometry.clone();
        std::thread::spawn(move || WindowCapture::new(&geometry, 3.).unwrap().close()).join().unwrap();
        std::thread::sleep(Duration::from_secs(3));
    }
}
