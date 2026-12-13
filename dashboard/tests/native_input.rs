//! `tests/test_native_input.py`: every SendInput call is fake; these tests never operate the desktop.

use bsgo::input::{ActionRecord, BackendOptions, Context, Journal, RecordingInputBackend, Scalar};
use bsgo::native_input::*;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

type Hook = Box<dyn Fn() + Send + Sync>;

struct FakeNativeApi {
    status: Mutex<WindowStatus>,
    at_point: Mutex<(isize, u32)>,
    desktop: Mutex<(i32, i32, i32, i32)>,
    physical_modifiers: Mutex<Vec<&'static str>>,
    sent: Mutex<Vec<Vec<INPUT>>>,
    sent_at: Mutex<Vec<Instant>>,
    send_counts: Mutex<VecDeque<Result<i64, String>>>,
    on_inspect: Mutex<Option<Hook>>,
    after_send: Mutex<Option<Hook>>,
    point_calls: Mutex<Vec<(i32, i32)>>,
    dpi_fails: Mutex<bool>,
    scan_code_forbidden: Mutex<bool>,
}

impl FakeNativeApi {
    fn new() -> Self {
        FakeNativeApi {
            status: Mutex::new(WindowStatus { hwnd: 100, pid: 200, alive: true, visible: true, minimized: false,
                                              client_size: (640, 480), screen_origin: (20, 40), foreground: 100 }),
            at_point: Mutex::new((100, 200)), desktop: Mutex::new((-1920, 0, 3840, 1080)),
            physical_modifiers: Mutex::new(vec![]), sent: Mutex::new(vec![]), sent_at: Mutex::new(vec![]),
            send_counts: Mutex::new(VecDeque::new()), on_inspect: Mutex::new(None), after_send: Mutex::new(None),
            point_calls: Mutex::new(vec![]), dpi_fails: Mutex::new(false), scan_code_forbidden: Mutex::new(false),
        }
    }

    fn sent(&self) -> Vec<Vec<INPUT>> {
        self.sent.lock().unwrap().clone()
    }

    fn batch_sizes(&self) -> Vec<usize> {
        self.sent().iter().map(Vec::len).collect()
    }

    fn gap(&self, a: usize, b: usize) -> f64 {
        let at = self.sent_at.lock().unwrap();
        (at[b] - at[a]).as_secs_f64()
    }

    fn set_status(&self, change: impl FnOnce(&mut WindowStatus)) {
        change(&mut self.status.lock().unwrap());
    }

    fn counts(&self, counts: Vec<Result<i64, String>>) {
        *self.send_counts.lock().unwrap() = counts.into();
    }
}

impl NativeApi for FakeNativeApi {
    fn dpi_enter(&self) -> Result<isize, String> {
        if *self.dpi_fails.lock().unwrap() { Err("DPI context unavailable".into()) } else { Ok(0) }
    }

    fn dpi_exit(&self, _previous: isize) {}

    fn inspect(&self, _hwnd: isize) -> Result<WindowStatus, String> {
        if let Some(hook) = self.on_inspect.lock().unwrap().as_ref() {
            hook();
        }
        Ok(self.status.lock().unwrap().clone())
    }

    fn window_at(&self, point: (i32, i32)) -> (isize, u32) {
        self.point_calls.lock().unwrap().push(point);
        *self.at_point.lock().unwrap()
    }

    fn virtual_desktop(&self) -> (i32, i32, i32, i32) {
        *self.desktop.lock().unwrap()
    }

    fn modifiers(&self) -> Vec<&'static str> {
        self.physical_modifiers.lock().unwrap().clone()
    }

    fn scan_code(&self, key: &str, _hwnd: isize) -> Result<(u16, bool), String> {
        assert!(!*self.scan_code_forbidden.lock().unwrap(), "virtual key mode requested a scan code");
        Ok(match key {
            "PageUp" => (0x49, true),
            "PageDown" => (0x51, true),
            _ => (0x1E, false),
        })
    }

    fn send(&self, events: &[INPUT]) -> Result<i64, String> {
        self.sent_at.lock().unwrap().push(Instant::now());
        self.sent.lock().unwrap().push(events.to_vec());
        let count = self.send_counts.lock().unwrap().pop_front();
        if let Some(hook) = self.after_send.lock().unwrap().as_ref() {
            hook();
        }
        count.unwrap_or(Ok(events.len() as i64))
    }

    fn last_error(&self) -> u32 {
        5
    }
}

struct Setup {
    backend: Arc<RecordingInputBackend>,
    api: Arc<FakeNativeApi>,
    dispatcher: Arc<NativeInputDispatcher>,
}

fn try_setup(options: DispatcherOptions) -> Result<Setup, bsgo::input::ValueError> {
    let backend = Arc::new(RecordingInputBackend::new(BackendOptions {
        session_id: "native-test".into(), layout_id: "receiver".into(), width: 640, height: 480, ..Default::default()
    }).unwrap());
    let api = Arc::new(FakeNativeApi::new());
    let dispatcher = NativeInputDispatcher::new(Arc::clone(&backend), 100, 200, (640, 480), (20, 40),
        DispatcherOptions { api: Some(api.clone()), ..options })?;
    Ok(Setup { backend, api, dispatcher: Arc::new(dispatcher) })
}

fn setup(options: DispatcherOptions) -> Setup {
    try_setup(options).unwrap()
}

fn defaults() -> DispatcherOptions {
    DispatcherOptions::default()
}

fn ctx() -> Context {
    Context::default()
}

impl Setup {
    fn deliver(&self) -> DeliveryRecord {
        let action = self.backend.get_action(Some(0.)).unwrap().expect("a queued action");
        self.dispatcher.dispatch(&action)
    }

    fn action(&self) -> ActionRecord {
        self.backend.get_action(Some(0.)).unwrap().unwrap()
    }
}

fn tag(sequence: u64) -> usize {
    input_tag(sequence).unwrap() as usize
}

#[test]
fn wheel_one_notch_has_signed_data_and_pointer_settle() {
    for (steps, encoded) in [(1i64, 120u32), (-1, (-120i32) as u32)] {
        let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.05, ..defaults() });
        let record = s.backend.wheel_mouse(120, 160, steps, &ctx()).unwrap();
        let delivery = s.deliver();
        assert_eq!((delivery.kind.as_str(), delivery.outcome.as_str(), delivery.inserted_count), ("mouse_wheel", "injected", 2));
        assert_eq!(s.api.batch_sizes(), [1, 1]);
        assert!(s.api.gap(0, 1) >= 0.045);
        let notch = s.api.sent()[1][0].mi();
        assert_eq!(notch.dw_flags, MOUSEEVENTF_WHEEL);
        assert_eq!(notch.mouse_data, encoded);
        assert_eq!(notch.dw_extra_info, tag(record.sequence));
        assert_eq!(*s.api.point_calls.lock().unwrap(), [(140, 200), (140, 200), (140, 200)]);
    }
}

#[test]
fn wheel_cancel_or_focus_loss_during_settle_never_sends_notch() {
    for change in ["cancel", "focus"] {
        let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.01, ..defaults() });
        let (backend, api) = (Arc::clone(&s.backend), Arc::downgrade(&s.api));
        *s.api.after_send.lock().unwrap() = Some(Box::new(move || {
            if change == "cancel" {
                backend.cancel("test");
            } else {
                api.upgrade().unwrap().set_status(|st| st.foreground = 999);
            }
        }));
        s.backend.wheel_mouse(120, 160, 1, &ctx()).unwrap();
        let outcome = s.deliver().outcome;
        assert!(outcome == "partial" || outcome == "failed", "{change}: {outcome}");
        assert_eq!(s.api.batch_sizes(), [1]);
    }
}

#[test]
fn wheel_enforces_minimum_pointer_settle_even_at_default() {
    let s = setup(defaults());
    s.backend.wheel_mouse(120, 160, 1, &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert!(s.api.gap(0, 1) >= 0.045);
}

#[test]
fn pointer_settles_before_button_down() {
    let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.05, minimum_mouse_hold_seconds: 0.05, ..defaults() });
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.api.batch_sizes(), [1, 1, 1]);
    assert!(s.api.gap(0, 1) >= 0.045);
    assert!(s.api.gap(1, 2) >= 0.045);
    assert!(s.dispatcher.injected_held_buttons().is_empty());
}

#[test]
fn focus_loss_during_pointer_settle_never_sends_down() {
    let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.01, ..defaults() });
    let api = Arc::downgrade(&s.api);
    *s.api.after_send.lock().unwrap() = Some(Box::new(move || api.upgrade().unwrap().set_status(|st| st.foreground = 999)));
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "failed");
    assert_eq!(s.api.batch_sizes(), [1]);
    assert!(s.dispatcher.injected_held_buttons().is_empty());
}

#[test]
fn contract_refusal_during_pointer_settle_is_a_skip_not_a_partial() {
    // Live: the click's image went stale during the settle; reported as a partial
    // SendInput, the withheld press ended scan_field as input_not_delivered.
    for kind in ["click", "wheel"] {
        let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.01, ..defaults() });
        let allowed = Arc::new(Mutex::new(true));
        let feedback = Arc::new(Mutex::new(Vec::<String>::new()));
        let (guard_allowed, observed) = (Arc::clone(&allowed), Arc::clone(&feedback));
        s.backend.set_delivery_contract(Arc::new(move |_| *guard_allowed.lock().unwrap()),
            Some(Arc::new(move |_, outcome| observed.lock().unwrap().push(outcome.into())))).unwrap();
        let go_stale = Arc::clone(&allowed);
        *s.api.after_send.lock().unwrap() = Some(Box::new(move || *go_stale.lock().unwrap() = false));
        if kind == "click" {
            s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
        } else {
            s.backend.wheel_mouse(120, 100, 1, &ctx()).unwrap();
        }
        let result = s.deliver();
        assert_eq!(result.outcome, "skipped_dependency", "{kind}");
        assert_eq!((result.requested_count, result.inserted_count), (if kind == "click" { 3 } else { 2 }, 1), "{kind}");
        assert_eq!(s.api.batch_sizes(), [1], "{kind}");
        assert!(s.dispatcher.injected_held_buttons().is_empty(), "{kind}");
        assert_eq!(*feedback.lock().unwrap(), ["skipped_dependency"], "{kind}");
        assert_eq!(s.dispatcher.error(), None, "{kind}");
    }
}

#[test]
fn canceled_pointer_settle_never_sends_down() {
    let s = setup(DispatcherOptions { minimum_mouse_settle_seconds: 0.01, ..defaults() });
    let backend = Arc::clone(&s.backend);
    *s.api.after_send.lock().unwrap() = Some(Box::new(move || { backend.cancel("test"); }));
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "partial");
    assert_eq!(s.api.sent().len(), 1);
    assert!(s.dispatcher.injected_held_buttons().is_empty());
}

#[test]
fn mouse_hold_splits_down_and_up_across_render_frames() {
    let s = setup(DispatcherOptions { minimum_mouse_hold_seconds: 0.05, ..defaults() });
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.api.batch_sizes(), [2, 1]);
    assert!(s.api.gap(0, 1) >= 0.045);
    assert!(s.dispatcher.injected_held_buttons().is_empty());
}

#[test]
fn failed_mouse_up_retains_release_for_emergency_cleanup() {
    let s = setup(DispatcherOptions { minimum_mouse_hold_seconds: 0.01, ..defaults() });
    s.api.counts(vec![Ok(2), Ok(0), Ok(1)]);
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "partial");
    assert!(s.dispatcher.injected_held_buttons().is_empty());
    let sent = s.api.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2][0].mi().dw_flags, 4);
}

#[test]
fn cancellation_interrupts_mouse_dwell_and_releases_down() {
    let s = setup(DispatcherOptions { minimum_mouse_hold_seconds: 0.5, ..defaults() });
    s.backend.click_mouse(120, 100, "left", &ctx()).unwrap();
    let (backend, api) = (Arc::clone(&s.backend), Arc::clone(&s.api));
    let canceler = thread::spawn(move || {
        while api.sent.lock().unwrap().is_empty() {
            thread::sleep(Duration::from_millis(1));
        }
        backend.cancel("test_cancel");
    });
    s.deliver();
    canceler.join().unwrap();
    assert!(s.dispatcher.injected_held_buttons().is_empty());
    assert!(s.api.gap(0, 1) < 0.2);
}

#[test]
fn mouse_hold_duration_is_bounded() {
    for value in [-1., 0.6, f64::NAN] {
        assert!(try_setup(DispatcherOptions { minimum_mouse_hold_seconds: value, ..defaults() }).is_err());
        assert!(try_setup(DispatcherOptions { minimum_mouse_settle_seconds: value, ..defaults() }).is_err());
    }
}

#[test]
fn already_dequeued_press_up_releases_injected_down_after_cancel() {
    let s = setup(defaults());
    s.backend.press_key("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    let up = s.action();
    s.backend.cancel("cancel_after_up_dequeue");
    s.api.set_status(|st| st.foreground = 999);
    assert_eq!(s.dispatcher.dispatch(&up).outcome, "injected");
    assert!(s.dispatcher.injected_held_keys().is_empty());
    let sent = s.api.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent[1][0].ki().dw_flags & KEYEVENTF_KEYUP != 0);
}

#[test]
fn delivery_contract_is_rechecked_after_geometry_and_reports_rejection() {
    let s = setup(defaults());
    let allowed = Arc::new(Mutex::new(true));
    let feedback = Arc::new(Mutex::new(Vec::<String>::new()));
    let (guard_allowed, observed) = (Arc::clone(&allowed), Arc::clone(&feedback));
    s.backend.set_delivery_contract(Arc::new(move |_| *guard_allowed.lock().unwrap()),
        Some(Arc::new(move |_, outcome| observed.lock().unwrap().push(outcome.into())))).unwrap();
    let invalidate = Arc::clone(&allowed);
    *s.api.on_inspect.lock().unwrap() = Some(Box::new(move || *invalidate.lock().unwrap() = false));
    s.backend.press_key("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "skipped_dependency");
    assert!(s.api.sent().is_empty());
    assert_eq!(*feedback.lock().unwrap(), ["skipped_dependency"]);
}

#[test]
fn input_abi_is_full_union_with_pointer_sized_extra_info() {
    assert_eq!(std::mem::size_of::<INPUT>(), 40);
    assert_eq!(std::mem::size_of::<MOUSEINPUT>(), 32);
    assert_eq!(std::mem::size_of::<KEYBDINPUT>(), 24);
    assert_eq!(std::mem::offset_of!(INPUT, payload), 8);
}

#[test]
fn tag_is_32_bit_with_common_prefix_and_distinct_24_bit_sequences() {
    assert_eq!(input_tag(0), Ok(0x42000000));
    assert_eq!(input_tag(1), Ok(0x42000001));
    assert_eq!(input_tag(MAX_INPUT_SEQUENCE), Ok(0x42FFFFFF));
    assert_eq!(input_tag(MAX_INPUT_SEQUENCE).unwrap() as u32 as u64, input_tag(MAX_INPUT_SEQUENCE).unwrap());
    assert!(input_tag(MAX_INPUT_SEQUENCE + 1).is_err());
}

#[test]
fn out_of_range_native_sequence_rejected_without_injection() {
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    let result = s.dispatcher.dispatch(&ActionRecord { sequence: MAX_INPUT_SEQUENCE + 1, ..action });
    assert_eq!(result.outcome, "failed");
    assert_eq!(result.extra_info, 0);
    assert!(s.backend.canceled());
    assert!(s.api.sent().is_empty());
}

#[test]
fn extended_scan_code_press_and_release_have_matching_tags() {
    let s = setup(defaults());
    let (down, up) = s.backend.press_key("PageUp", &ctx()).unwrap();
    let first = s.deliver();
    let second = s.deliver();
    assert_eq!((first.inserted_count, second.inserted_count), (1, 1));
    assert_eq!(first.outcome, "injected");
    let events: Vec<KEYBDINPUT> = s.api.sent().iter().map(|b| b[0].ki()).collect();
    assert_eq!(events.iter().map(|e| e.w_scan).collect::<Vec<_>>(), [0x49, 0x49]);
    assert_eq!(events[0].dw_flags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY);
    assert_eq!(events[1].dw_flags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
    assert_eq!(events.iter().map(|e| e.w_vk).collect::<Vec<_>>(), [0, 0]);
    assert_eq!(events.iter().map(|e| e.dw_extra_info).collect::<Vec<_>>(), [tag(down.sequence), tag(up.sequence)]);
    assert!(s.dispatcher.injected_held_keys().is_empty());
    assert_eq!(first.evidence, "windows_input_stream_insertion");
}

#[test]
fn virtual_key_mode_presses_and_releases_page_keys_with_matching_tags() {
    let s = setup(DispatcherOptions { keyboard_mode: "virtual_key".into(), minimum_key_hold_seconds: 0.05, ..defaults() });
    *s.api.scan_code_forbidden.lock().unwrap() = true;
    let (up_down, up_up) = s.backend.press_key("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "injected");
    s.backend.cleanup_stop().unwrap();
    let page_down: Vec<ActionRecord> = s.backend.records().into_iter().filter(|r| r.key.as_deref() == Some("PageDown")).collect();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "injected");
    let events: Vec<KEYBDINPUT> = s.api.sent().iter().map(|b| b[0].ki()).collect();
    assert_eq!(events.iter().map(|e| e.w_vk).collect::<Vec<_>>(), [0x21, 0x21, 0x22, 0x22]);
    assert_eq!(events.iter().map(|e| e.w_scan).collect::<Vec<_>>(), [0, 0, 0, 0]);
    assert_eq!(events.iter().map(|e| e.dw_flags).collect::<Vec<_>>(), [0, KEYEVENTF_KEYUP, 0, KEYEVENTF_KEYUP]);
    assert_eq!(events.iter().map(|e| e.dw_extra_info).collect::<Vec<_>>(),
               [&up_down, &up_up, &page_down[0], &page_down[1]].map(|r| tag(r.sequence)));
    assert!(s.api.gap(0, 1) >= 0.045);
    assert!(s.api.gap(2, 3) >= 0.045);
    assert!(s.dispatcher.injected_held_keys().is_empty());
}

#[test]
fn virtual_key_emergency_release_preserves_down_encoding() {
    let s = setup(DispatcherOptions { keyboard_mode: "virtual_key".into(), ..defaults() });
    s.backend.key_down("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    // The stored encoding, not mutable dispatcher configuration, governs up.
    s.dispatcher.set_keyboard_mode("scan_code");
    s.api.set_status(|st| st.foreground = 101);
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "failed");
    let release = s.api.sent().last().unwrap()[0].ki();
    assert_eq!((release.w_vk, release.w_scan, release.dw_flags), (0x21, 0, KEYEVENTF_KEYUP));
    assert!(s.dispatcher.injected_held_keys().is_empty());
}

#[test]
fn virtual_key_uncertain_down_attempts_matching_emergency_release() {
    let s = setup(DispatcherOptions { keyboard_mode: "virtual_key".into(), ..defaults() });
    s.backend.press_key("PageDown", &ctx()).unwrap();
    s.api.counts(vec![Err("uncertain insertion".into()), Ok(1)]);
    assert_eq!(s.deliver().outcome, "failed");
    let sent = s.api.sent();
    assert_eq!(sent.iter().map(|b| b[0].ki().w_vk).collect::<Vec<_>>(), [0x22, 0x22]);
    assert_eq!(sent[1][0].ki().dw_flags, KEYEVENTF_KEYUP);
    assert!(s.dispatcher.injected_held_keys().is_empty());
}

#[test]
fn virtual_key_mode_validation() {
    for value in ["", "vk", "SCAN_CODE"] {
        assert!(try_setup(DispatcherOptions { keyboard_mode: value.into(), ..defaults() }).is_err(), "{value}");
    }
}

#[test]
fn configured_key_dwell_starts_at_insertion_for_pageup_and_cleanup_pagedown() {
    let s = setup(DispatcherOptions { minimum_key_hold_seconds: 0.05, ..defaults() });
    s.backend.press_key("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "injected");
    assert!(s.api.gap(0, 1) >= 0.045);
    s.backend.cleanup_stop().unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "injected");
    assert!(s.api.gap(2, 3) >= 0.045);
    assert!(s.dispatcher.injected_held_keys().is_empty());
}

#[test]
fn key_dwell_validation() {
    for value in [-0.01, 0.501, f64::NAN, f64::INFINITY] {
        assert!(try_setup(DispatcherOptions { minimum_key_hold_seconds: value, ..defaults() }).is_err(), "{value}");
    }
    let s = setup(DispatcherOptions { minimum_key_hold_seconds: 0.05, ..defaults() });
    assert_eq!(s.dispatcher.minimum_key_hold_seconds, 0.05);
}

#[test]
fn stop_interrupts_dwell_and_releases_injected_key() {
    let s = setup(DispatcherOptions { minimum_key_hold_seconds: 0.5, ..defaults() });
    s.dispatcher.start().unwrap();
    s.backend.press_key("PageUp", &ctx()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while s.dispatcher.deliveries().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(s.dispatcher.deliveries()[0].outcome, "injected");
    let started = Instant::now();
    assert_eq!(s.dispatcher.stop(1.), Ok(true));
    assert!(started.elapsed() < Duration::from_millis(450));
    assert!(s.dispatcher.injected_held_keys().is_empty());
    assert!(s.api.sent().last().unwrap()[0].ki().dw_flags & KEYEVENTF_KEYUP != 0);
}

#[test]
fn focus_change_during_dwell_rechecks_and_emergency_releases() {
    let s = setup(DispatcherOptions { minimum_key_hold_seconds: 0.2, ..defaults() });
    s.backend.press_key("PageUp", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    let up = s.action();
    let dispatcher = Arc::clone(&s.dispatcher);
    let worker = thread::spawn(move || dispatcher.dispatch(&up));
    thread::sleep(Duration::from_millis(40));
    s.api.set_status(|st| st.foreground = 101);
    let delivery = worker.join().unwrap();
    assert_eq!(delivery.outcome, "failed");
    assert!(s.dispatcher.injected_held_keys().is_empty());
    assert!(s.api.sent().last().unwrap()[0].ki().dw_flags & KEYEVENTF_KEYUP != 0);
    assert!(s.backend.canceled());
}

#[test]
fn mouse_click_is_one_batch_and_maps_virtual_desktop() {
    let s = setup(defaults());
    let click = s.backend.click_mouse(120, 160, "left", &ctx()).unwrap();
    let delivery = s.deliver();
    assert_eq!((delivery.requested_count, delivery.inserted_count), (3, 3));
    let sent = s.api.sent();
    assert_eq!(sent.len(), 1);
    let (movement, down, up) = (sent[0][0].mi(), sent[0][1].mi(), sent[0][2].mi());
    assert_eq!(*s.api.point_calls.lock().unwrap(), [(140, 200), (140, 200)]);
    assert_eq!(movement.dw_flags, 1 | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
    // round((140 + 1920) * 65535 / 3839), round(200 * 65535 / 1079)
    assert_eq!((movement.dx, movement.dy), (35166, 12147));
    assert_eq!((down.dw_flags, up.dw_flags), (2, 4));
    assert!(sent[0].iter().all(|e| e.mi().dw_extra_info == tag(click.sequence)));
    assert!(s.dispatcher.injected_held_buttons().is_empty());
}

#[test]
fn move_has_no_button_side_effect() {
    let s = setup(defaults());
    s.backend.move_mouse(1, 2, &ctx()).unwrap();
    assert_eq!(s.deliver().inserted_count, 1);
    assert_eq!(s.api.sent()[0][0].mi().dw_flags, 1 | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
}

#[test]
fn window_guard_rejects_changed_focus_geometry_identity_or_visibility() {
    let changes: [fn(&mut WindowStatus); 8] = [
        |s| s.foreground = 101, |s| s.client_size = (641, 480), |s| s.screen_origin = (21, 40), |s| s.pid = 201,
        |s| s.hwnd = 101, |s| s.alive = false, |s| s.minimized = true, |s| s.visible = false,
    ];
    for change in changes {
        let s = setup(defaults());
        s.backend.press_key("A", &ctx()).unwrap();
        s.api.set_status(change);
        assert_eq!(s.deliver().outcome, "failed");
        assert!(s.api.sent().is_empty());
        assert!(s.backend.canceled());
        assert!(s.dispatcher.error().is_some());
    }
}

#[test]
fn covered_click_and_invalid_virtual_desktop_rejected() {
    for (at_point, desktop) in [(Some((101, 200)), None), (Some((100, 201)), None), (None, Some((0, 0, 100, 100)))] {
        let s = setup(defaults());
        s.backend.click_mouse(300, 200, "left", &ctx()).unwrap();
        if let Some(point) = at_point {
            *s.api.at_point.lock().unwrap() = point;
        }
        if let Some(area) = desktop {
            *s.api.desktop.lock().unwrap() = area;
        }
        assert_eq!(s.deliver().outcome, "failed");
        assert!(s.api.sent().is_empty());
    }
}

#[test]
fn external_modifiers_rejected_without_changing_them() {
    for modifier in ["Shift", "Control", "Alt", "Win"] {
        let s = setup(defaults());
        s.backend.press_key("A", &ctx()).unwrap();
        *s.api.physical_modifiers.lock().unwrap() = vec![modifier];
        let delivery = s.deliver();
        assert_eq!(delivery.outcome, "failed");
        assert_eq!(delivery.reason, format!("external modifier held: {modifier}"));
        assert!(s.api.sent().is_empty());
    }
}

#[test]
fn own_injected_modifier_can_be_released() {
    let s = setup(defaults());
    s.backend.key_down("Shift", &ctx()).unwrap();
    s.deliver();
    *s.api.physical_modifiers.lock().unwrap() = vec!["Shift"];
    s.backend.key_up("Shift", &ctx()).unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert!(s.dispatcher.injected_held_keys().is_empty());
}

#[test]
fn cancel_after_dequeue_skips_ordinary_request() {
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    s.backend.cancel("canceled");
    assert_eq!(s.dispatcher.dispatch(&action).outcome, "skipped_canceled");
    assert!(s.api.sent().is_empty());
}

#[test]
fn cancel_during_geometry_inspection_skips_before_sendinput() {
    let s = setup(defaults());
    s.backend.press_key("A", &ctx()).unwrap();
    let backend = Arc::clone(&s.backend);
    *s.api.on_inspect.lock().unwrap() = Some(Box::new(move || { backend.cancel("canceled"); }));
    assert_eq!(s.deliver().outcome, "skipped_canceled");
    assert!(s.api.sent().is_empty());
}

#[test]
fn injected_hold_is_released_on_focus_loss_without_new_press() {
    let s = setup(defaults());
    s.backend.key_down("A", &ctx()).unwrap();
    s.deliver();
    assert_eq!(s.dispatcher.injected_held_keys(), ["A"]);
    s.api.set_status(|st| st.foreground = 101);
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let failed = s.deliver();
    assert_eq!(failed.outcome, "failed");
    assert_eq!(failed.reason, "target is not the exact foreground window");
    let sent = s.api.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent[1][0].ki().dw_flags & KEYEVENTF_KEYUP != 0);
    assert!(s.dispatcher.injected_held_keys().is_empty());
    assert_eq!(s.backend.cancel_reason().as_deref(), Some("native dispatcher: target is not the exact foreground window"));
}

#[test]
fn cleanup_release_bypasses_focus_but_cleanup_stop_does_not() {
    let s = setup(defaults());
    s.backend.key_down("A", &ctx()).unwrap();
    s.deliver();
    s.api.set_status(|st| st.foreground = 101);
    s.backend.cancel("canceled");
    s.backend.cleanup_stop().unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "failed");
    let sent = s.api.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|b| b[0].ki().w_scan != 0x51));
}

#[test]
fn cleanup_stop_delivered_only_with_valid_target() {
    let s = setup(defaults());
    s.backend.cancel("canceled");
    s.backend.cleanup_stop().unwrap();
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.deliver().outcome, "injected");
    assert_eq!(s.api.sent().iter().map(|b| b[0].ki().w_scan).collect::<Vec<_>>(), [0x51, 0x51]);
}

#[test]
fn partial_mouse_insertion_releases_button_and_cancels_no_replay() {
    let s = setup(defaults());
    s.backend.click_mouse(120, 160, "left", &ctx()).unwrap();
    s.backend.press_key("PageUp", &ctx()).unwrap();
    s.api.counts(vec![Ok(2), Ok(1)]);
    let delivery = s.deliver();
    assert_eq!((delivery.outcome.as_str(), delivery.inserted_count, delivery.error_code), ("partial", 2, 5));
    assert!(s.backend.canceled());
    assert!(s.dispatcher.injected_held_buttons().is_empty());
    assert_eq!(s.api.sent()[1][0].mi().dw_flags, 4);
    assert_eq!(s.backend.get_action(Some(0.)).unwrap(), None);
    assert_eq!(s.dispatcher.deliveries()[1].kind, "emergency_release");
    assert_eq!(s.dispatcher.error().as_deref(), Some("SendInput inserted 2/3 events (error 5)"));
}

#[test]
fn zero_keyboard_insertion_does_not_claim_hold_or_receipt() {
    let s = setup(defaults());
    s.backend.press_key("A", &ctx()).unwrap();
    s.api.counts(vec![Ok(0)]);
    assert_eq!(s.deliver().inserted_count, 0);
    assert!(s.backend.canceled());
    assert!(s.dispatcher.injected_held_keys().is_empty());
    let error = s.dispatcher.error().unwrap();
    assert!(error.contains("0/1") && !error.contains("UIPI"));
}

#[test]
fn native_call_exception_attempts_release_for_uncertain_offered_down() {
    for request in ["key", "mouse"] {
        let s = setup(defaults());
        if request == "key" {
            s.backend.press_key("A", &ctx()).unwrap();
        } else {
            s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
        }
        s.api.counts(vec![Err("native call failed after unknown insertion".into()), Ok(1)]);
        assert_eq!(s.deliver().outcome, "failed");
        assert!(s.backend.canceled());
        let sent = s.api.sent();
        assert_eq!(sent.len(), 2);
        let release = sent[1][0];
        if request == "key" {
            assert!(release.ki().dw_flags & KEYEVENTF_KEYUP != 0);
        } else {
            assert!(release.mi().dw_flags & 4 != 0);
        }
        assert!(s.dispatcher.injected_held_keys().is_empty());
        assert!(s.dispatcher.injected_held_buttons().is_empty());
    }
}

#[test]
fn dpi_context_failure_cancels_before_injection() {
    let s = setup(defaults());
    s.backend.press_key("A", &ctx()).unwrap();
    *s.api.dpi_fails.lock().unwrap() = true;
    assert_eq!(s.deliver().outcome, "failed");
    assert!(s.backend.canceled());
    assert!(s.api.sent().is_empty());
}

#[test]
fn failed_release_remains_visible_and_stop_returns_false() {
    let s = setup(defaults());
    s.backend.key_down("A", &ctx()).unwrap();
    s.deliver();
    s.api.counts(vec![Ok(0); 10]);
    assert_eq!(s.dispatcher.stop(2.), Ok(false));
    assert_eq!(s.dispatcher.injected_held_keys(), ["A"]);
    assert!(s.dispatcher.error().unwrap().contains("incomplete"));
}

#[test]
fn stop_cancels_queue_releases_injected_holds_and_does_not_press_queued_stop() {
    let s = setup(defaults());
    s.backend.key_down("A", &ctx()).unwrap();
    s.deliver();
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    s.backend.cleanup_stop().unwrap();
    assert_eq!(s.dispatcher.stop(2.), Ok(true));
    assert!(s.backend.canceled());
    assert!(s.dispatcher.injected_held_keys().is_empty());
    let sent = s.api.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent[1][0].ki().dw_flags & KEYEVENTF_KEYUP != 0);
}

#[test]
fn replay_and_stale_session_are_rejected() {
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    s.dispatcher.dispatch(&action);
    assert_eq!(s.dispatcher.dispatch(&action).outcome, "rejected_replay");
    assert_eq!(s.api.sent().len(), 1);
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    s.backend.new_session("changed", None, false).unwrap();
    assert_eq!(s.dispatcher.dispatch(&action).outcome, "failed");
    assert!(s.api.sent().is_empty());
}

#[test]
fn no_win_key_or_forged_cleanup_mouse_allowed() {
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    let forged = ActionRecord { kind: "key_down".into(), key: Some("Win".into()), ..action };
    assert_eq!(s.dispatcher.dispatch(&forged).outcome, "failed");
    assert!(s.api.sent().is_empty());
    let s = setup(defaults());
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    let forged = ActionRecord { metadata: vec![("cleanup".into(), Scalar::Bool(true))], ..action };
    let delivery = s.dispatcher.dispatch(&forged);
    assert_eq!((delivery.outcome.as_str(), delivery.reason.as_str()), ("failed", "unsupported cleanup action"));
    assert!(s.api.sent().is_empty());
}

#[test]
fn thread_consumes_bounded_queue_and_shutdown_is_joined() {
    let s = setup(defaults());
    s.dispatcher.start().unwrap();
    s.backend.press_key("PageUp", &ctx()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while s.dispatcher.deliveries().len() < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.dispatcher.deliveries().len(), 2);
    assert_eq!(s.dispatcher.stop(1.), Ok(true));
    assert!(!s.dispatcher.thread_alive());
    assert!(s.dispatcher.start().is_err());
}

#[test]
fn delivery_records_do_not_mutate_snapshot() {
    let s = setup(defaults());
    s.backend.press_key("A", &ctx()).unwrap();
    let first = s.deliver();
    let snapshot = s.dispatcher.deliveries();
    s.deliver();
    assert_eq!(snapshot, [first]);
}

#[test]
fn recent_delivery_history_rolls_without_stopping_native_actions() {
    let s = setup(DispatcherOptions { history_capacity: Some(3), ..defaults() });
    let mut first = None;
    for _ in 0..12 {
        s.backend.press_key("A", &ctx()).unwrap();
        for _ in 0..2 {
            let action = s.action();
            first.get_or_insert(action.clone());
            assert_eq!(s.dispatcher.dispatch(&action).outcome, "injected");
        }
    }
    assert!(!s.backend.canceled());
    assert_eq!(s.dispatcher.error(), None);
    assert_eq!(s.api.sent().len(), 24);
    assert_eq!(s.dispatcher.deliveries().iter().map(|d| d.request_sequence.unwrap()).collect::<Vec<_>>(), [22, 23, 24]);
    let stats = s.dispatcher.delivery_stats();
    assert_eq!((&stats["total"], &stats["retained"], &stats["evicted"], &stats["logging_gaps"]),
               (&Value::from(24), &Value::from(3), &Value::from(21), &Value::from(0)));
    assert_eq!(stats["last_processed_sequence"], 24);
    // Replay protection cannot depend on retained telemetry. The evicted first ID stays rejected.
    assert_eq!(s.dispatcher.dispatch(&first.unwrap()).outcome, "rejected_replay");
    assert_eq!(s.api.sent().len(), 24);
    assert!(s.backend.canceled());
}

struct Recorder {
    events: Mutex<Vec<Value>>,
    mode: &'static str,
}

impl Journal for Recorder {
    fn submit(&self, event: Value) -> Result<bool, String> {
        match self.mode {
            "ok" => {
                self.events.lock().unwrap().push(event);
                Ok(true)
            }
            "broken" => Err("journal unavailable".into()),
            _ => Ok(false),
        }
    }
}

#[test]
fn nonblocking_delivery_journal_preserves_all_events_after_eviction() {
    let journal = Arc::new(Recorder { events: Mutex::new(vec![]), mode: "ok" });
    let s = setup(DispatcherOptions { history_capacity: Some(2), journal: Some(journal.clone()), ..defaults() });
    for _ in 0..5 {
        s.backend.press_key("PageUp", &ctx()).unwrap();
        s.deliver();
        s.deliver();
    }
    assert_eq!(s.dispatcher.deliveries().len(), 2);
    let events = journal.events.lock().unwrap();
    assert_eq!(events.len(), 10);
    assert!(events.iter().all(|e| e["event"] == "native_delivery"));
    assert_eq!(events.iter().map(|e| e["record"]["request_sequence"].as_u64().unwrap()).collect::<Vec<_>>(),
               (1..=10).collect::<Vec<_>>());
    assert_eq!(events[0]["record"].as_object().unwrap().keys().collect::<Vec<_>>(),
               ["request_sequence", "at", "kind", "outcome", "requested_count", "inserted_count", "extra_info",
                "reason", "error_code", "evidence"]);
    assert_eq!(s.dispatcher.delivery_stats()["logging_gaps"], 0);
}

#[test]
fn delivery_logging_failure_never_blocks_hold_release_or_cleanup_stop() {
    for mode in ["full", "broken"] {
        let journal = Arc::new(Recorder { events: Mutex::new(vec![]), mode });
        let s = setup(DispatcherOptions { history_capacity: Some(1), journal: Some(journal), ..defaults() });
        s.backend.key_down("A", &ctx()).unwrap();
        assert_eq!(s.deliver().outcome, "injected");
        assert_eq!(s.dispatcher.error(), None);
        assert!(!s.backend.canceled());
        s.backend.cancel("canceled");
        s.backend.cleanup_stop().unwrap();
        for _ in 0..3 {
            assert_eq!(s.deliver().outcome, "injected");
        }
        assert!(s.dispatcher.injected_held_keys().is_empty());
        assert_eq!(s.dispatcher.error(), None);
        let stats = s.dispatcher.delivery_stats();
        assert_eq!((&stats["total"], &stats["retained"], &stats["evicted"], &stats["logging_gaps"]),
                   (&Value::from(4), &Value::from(1), &Value::from(3), &Value::from(4)));
    }
}

#[test]
fn out_of_order_forwarded_sequence_rejected_without_duplicate_input() {
    let s = setup(DispatcherOptions { history_capacity: Some(1), ..defaults() });
    s.backend.click_mouse(20, 20, "left", &ctx()).unwrap();
    let action = s.action();
    assert_eq!(s.dispatcher.dispatch(&ActionRecord { sequence: 10, ..action.clone() }).outcome, "injected");
    assert_eq!(s.dispatcher.dispatch(&ActionRecord { sequence: 9, ..action }).outcome, "rejected_replay");
    assert_eq!(s.api.sent().len(), 1);
}

#[test]
fn history_capacity_validation_and_default() {
    let s = setup(defaults());
    assert_eq!(s.dispatcher.delivery_stats()["history_capacity"], s.backend.record_capacity());
    for capacity in [0, -1] {
        assert!(try_setup(DispatcherOptions { history_capacity: Some(capacity), ..defaults() }).is_err());
    }
}

#[test]
fn constructor_rejects_coordinate_dimension_mismatch() {
    let s = setup(defaults());
    let api: Arc<dyn NativeApi> = s.api.clone();
    assert!(NativeInputDispatcher::new(Arc::clone(&s.backend), 100, 200, (640, 481), (20, 40),
        DispatcherOptions { api: Some(api), ..defaults() }).is_err());
}

#[test]
fn delivery_contract_may_read_earlier_deliveries_while_a_dispatch_runs() {
    let s = setup(defaults());
    let slot: Arc<std::sync::OnceLock<Arc<NativeInputDispatcher>>> = Arc::new(std::sync::OnceLock::new());
    let seen = Arc::new(Mutex::new(Vec::<usize>::new()));
    let (reader, counts) = (Arc::clone(&slot), Arc::clone(&seen));
    s.backend.set_delivery_contract(Arc::new(move |_| {
        counts.lock().unwrap().push(reader.get().unwrap().deliveries().len());
        true
    }), None).unwrap();
    slot.set(Arc::clone(&s.dispatcher)).ok().unwrap();
    s.backend.press_key("PageUp", &ctx()).unwrap();
    let (backend, dispatcher) = (Arc::clone(&s.backend), Arc::clone(&s.dispatcher));
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            let action = backend.get_action(Some(0.)).unwrap().unwrap();
            assert_eq!(dispatcher.dispatch(&action).outcome, "injected");
        }
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(worker.is_finished(), "a delivery contract reading deliveries deadlocked the dispatcher");
    worker.join().unwrap();
    assert_eq!(s.dispatcher.deliveries().len(), 2);
    assert_eq!(seen.lock().unwrap().first(), Some(&0));
}
