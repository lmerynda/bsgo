//! System-wide F8-F11 hotkeys for the side panel; registration never sends input (`hotkeys.py`).
//!
//! `on_stop_everything` returns the outcome dict or `Err(type name)` for what Python
//! would raise. `claim` takes the JSON value the panel posted, since Python refuses
//! anything that is not exactly an int (bools and strings included).

use crate::event_log;
use crate::sync::Event;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub const MOD_NOREPEAT: u32 = 0x4000;
pub const WM_HOTKEY: u32 = 0x0312;
pub const WM_QUIT: u32 = 0x0012;
pub const VIRTUAL_KEYS: [(&str, u32); 4] = [("F8", 0x77), ("F9", 0x78), ("F10", 0x79), ("F11", 0x7A)];
/// F8 is handled by the core so Stop everything works even when no panel is open. The
/// others are published as requests; the panel applies its own start checks.
pub const KEY_ACTIONS: [(&str, &str); 4] = [("F8", "stop_everything"), ("F9", "scan_view"),
                                            ("F10", "approach"), ("F11", "auto_scan")];

pub fn action(key: &str) -> Option<&'static str> {
    KEY_ACTIONS.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
}

struct Inner {
    sequence: u64,
    last: Option<Value>,
    claimed: u64,
    registered: IndexMap<&'static str, Option<bool>>,
}

/// Monotonic hotkey sequence read by the panel; old presses are never replayed.
pub struct HotkeyEvents {
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
    inner: Mutex<Inner>,
}

impl Default for HotkeyEvents {
    fn default() -> Self {
        Self::new(Box::new(crate::clock::monotonic))
    }
}

impl HotkeyEvents {
    pub fn new(clock: Box<dyn Fn() -> f64 + Send + Sync>) -> Self {
        HotkeyEvents { clock, inner: Mutex::new(Inner { sequence: 0, last: None, claimed: 0,
            registered: KEY_ACTIONS.iter().map(|(k, _)| (*k, None)).collect() }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Panics on a key outside `KEY_ACTIONS`, as Python's `KEY_ACTIONS[key]` raises.
    pub fn record(&self, key: &str, outcome: Option<&str>) -> Value {
        let action = action(key).unwrap_or_else(|| panic!("KeyError: {key:?}"));
        let last = {
            let mut inner = self.lock();
            inner.sequence += 1;
            let last = json!({"sequence": inner.sequence, "key": key, "action": action,
                              "at": crate::pyjson::float((self.clock)()), "outcome": outcome});
            inner.last = Some(last.clone());
            last
        };
        event_log::emit("hotkeys", "hotkey_pressed", None,
                        json!({"key": key, "action": action, "outcome": outcome, "sequence": last["sequence"]}));
        last
    }

    /// Hand the latest press to exactly one panel; every other panel is refused.
    ///
    /// Several panels can be open at once (a reopened window, a panel left over from a
    /// restarted server). Without a single claim, one press would start a routine in
    /// one panel and stop it again in another.
    pub fn claim(&self, sequence: &Value, max_age: f64) -> Value {
        let last = {
            let mut inner = self.lock();
            let last = inner.last.clone();
            let wanted = sequence.as_i64();
            let Some(last) = last.filter(|l| wanted.is_some() && l["sequence"].as_i64() == wanted) else {
                return json!({"accepted": false, "reason": "hotkey_press_superseded"});
            };
            let wanted = wanted.unwrap() as u64;
            if inner.claimed >= wanted {
                return json!({"accepted": false, "reason": "hotkey_press_already_handled"});
            }
            let age = (self.clock)() - last["at"].as_f64().unwrap();
            if !(0. ..=max_age).contains(&age) {
                return json!({"accepted": false, "reason": "hotkey_press_expired"});
            }
            inner.claimed = wanted;
            last
        };
        event_log::emit("hotkeys", "hotkey_claimed", None,
                        json!({"key": last["key"], "action": last["action"], "sequence": sequence}));
        json!({"accepted": true, "reason": "hotkey_press_claimed", "action": last["action"]})
    }

    pub fn set_registered(&self, key: &str, value: Option<bool>) {
        if let Some(slot) = self.lock().registered.get_mut(key) {
            *slot = value;
        }
    }

    pub fn snapshot(&self) -> Value {
        let inner = self.lock();
        json!({"sequence": inner.sequence, "last": inner.last,
               "registered": inner.registered.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
               "actions": KEY_ACTIONS.iter().map(|(k, a)| (k.to_string(), json!(a))).collect::<serde_json::Map<_, _>>(),
               "server_monotonic": crate::pyjson::float((self.clock)())})
    }
}

/// `Ok(outcome)` or `Err(exception type name)`.
pub type StopEverything = Arc<dyn Fn() -> Result<Value, String> + Send + Sync>;

/// Owns RegisterHotKey on one message-loop thread; stop() unregisters them.
pub struct GlobalHotkeys {
    pub events: Arc<HotkeyEvents>,
    pub on_stop_everything: StopEverything,
    thread: Mutex<Option<JoinHandle<()>>>,
    thread_id: Arc<Mutex<Option<u32>>>,
    ready: Arc<Event>,
    finished: Arc<Event>,
}

impl GlobalHotkeys {
    pub fn new(events: Arc<HotkeyEvents>, on_stop_everything: StopEverything) -> Self {
        GlobalHotkeys { events, on_stop_everything, thread: Mutex::new(None), thread_id: Arc::new(Mutex::new(None)),
                        ready: Arc::new(Event::new()), finished: Arc::new(Event::new()) }
    }

    pub fn handle(&self, key: &str) -> Value {
        if key == "F8" {
            let reason = match (self.on_stop_everything)() {
                Ok(outcome) => outcome.get("reason").and_then(Value::as_str).map(str::to_string),
                Err(type_name) => Some(format!("stop_everything_failed:{type_name}")),
            };
            return self.events.record(key, reason.as_deref());
        }
        self.events.record(key, None)
    }

    /// Register the hotkeys on a new message-loop thread; returns `registered`.
    #[cfg(windows)]
    pub fn start(self: &Arc<Self>) -> Value {
        let this = Arc::clone(self);
        let thread = std::thread::Builder::new().name("side-panel-hotkeys".into())
            .spawn(move || {
                this.run();
                this.finished.set();
            }).expect("spawn hotkey thread");
        *self.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
        self.ready.wait(Some(2.));
        self.events.snapshot()["registered"].clone()
    }

    #[cfg(windows)]
    fn run(&self) {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey};
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG};
        // SAFETY: thread-local registration and message loop with no window.
        unsafe {
            *self.thread_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(GetCurrentThreadId());
            for (index, (key, vk)) in VIRTUAL_KEYS.iter().enumerate() {
                let ok = RegisterHotKey(None, index as i32 + 1, HOT_KEY_MODIFIERS(MOD_NOREPEAT), *vk).is_ok();
                self.events.set_registered(key, Some(ok));
            }
            self.ready.set();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.message == WM_HOTKEY && (1..=VIRTUAL_KEYS.len()).contains(&message.wParam.0) {
                    self.handle(VIRTUAL_KEYS[message.wParam.0 - 1].0);
                }
            }
            for index in 1..=VIRTUAL_KEYS.len() {
                let _ = UnregisterHotKey(None, index as i32);
            }
        }
    }

    /// The message-loop thread's id, once it runs (to post it messages).
    pub fn thread_id(&self) -> Option<u32> {
        *self.thread_id.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(windows)]
    pub fn stop(&self, timeout: f64) -> bool {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if thread.is_some() && let Some(id) = self.thread_id() {
            // SAFETY: posts WM_QUIT to our own message-loop thread.
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if self.finished.wait(Some(timeout)) && let Some(handle) = thread.take() {
                let _ = handle.join();
            }
        }
        thread.is_none() || self.finished.is_set()
    }
}
