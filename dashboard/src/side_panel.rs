//! Side panel services: hotkeys, the docked window, and the state the panel reads
//! (`side_panel.py`).
//!
//! Python's injectable collaborators are traits and closures here: the follower, the
//! hotkeys factory, the opener, and the command runner that ends the app's process tree.

use crate::dock_window::DockFollower;
use crate::hotkeys::{GlobalHotkeys, HotkeyEvents, StopEverything};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub trait Follower: Send + Sync {
    fn last(&self) -> Value;
    fn start(&self);
    fn stop(&self, timeout: f64);
}

impl Follower for DockFollower {
    fn last(&self) -> Value {
        DockFollower::last(self)
    }

    fn start(&self) {
        DockFollower::start(self)
    }

    fn stop(&self, timeout: f64) {
        DockFollower::stop(self, timeout)
    }
}

pub trait Hotkeys: Send + Sync {
    fn start(&self) -> Value;
    fn stop(&self, timeout: f64) -> bool;
}

#[cfg(windows)]
impl Hotkeys for Arc<GlobalHotkeys> {
    fn start(&self) -> Value {
        GlobalHotkeys::start(self)
    }

    fn stop(&self, timeout: f64) -> bool {
        GlobalHotkeys::stop(self, timeout)
    }
}

/// The started panel app (`subprocess.Popen`).
pub trait PanelProcess: Send {
    fn pid(&self) -> u32;
    /// `None` while the process runs.
    fn poll(&mut self) -> Option<i32>;
}

impl PanelProcess for std::process::Child {
    fn pid(&self) -> u32 {
        self.id()
    }

    fn poll(&mut self) -> Option<i32> {
        match self.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(_) => Some(-1),
        }
    }
}

pub type HotkeysFactory = Box<dyn Fn(Arc<HotkeyEvents>, StopEverything) -> Box<dyn Hotkeys> + Send + Sync>;
pub type Opener = Box<dyn Fn(&str) -> Option<Box<dyn PanelProcess>> + Send + Sync>;
pub type Runner = Box<dyn Fn(&[String]) + Send + Sync>;

/// `subprocess.run(args, stdout=DEVNULL, stderr=DEVNULL)`.
pub fn run_quietly(args: &[String]) {
    use std::process::{Command, Stdio};
    let _ = Command::new(&args[0]).args(&args[1..]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// `open_panel` on the built app; a failed start raises in Python and is a panic here.
pub fn default_opener() -> Opener {
    Box::new(|url| {
        crate::dock_window::open_panel(url, &crate::dock_window::panel_app(), crate::dock_window::popen)
            .unwrap_or_else(|e| panic!("OSError: {e}"))
            .map(|child| Box::new(child) as Box<dyn PanelProcess>)
    })
}

#[cfg(windows)]
pub fn default_hotkeys_factory() -> HotkeysFactory {
    Box::new(|events, stop| Box::new(Arc::new(GlobalHotkeys::new(events, stop))))
}

struct Inner {
    hotkeys: Option<Box<dyn Hotkeys>>,
    process: Option<Box<dyn PanelProcess>>,
    window_reason: Option<String>,
}

pub struct SidePanel {
    pub events: Arc<HotkeyEvents>,
    pub follower: Arc<dyn Follower>,
    hotkeys_factory: HotkeysFactory,
    opener: Opener,
    runner: Runner,
    inner: Mutex<Inner>,
}

#[cfg(windows)]
impl Default for SidePanel {
    fn default() -> Self {
        Self::new(None, None, default_hotkeys_factory(), default_opener(), Box::new(run_quietly))
    }
}

impl SidePanel {
    pub fn new(events: Option<Arc<HotkeyEvents>>, follower: Option<Arc<dyn Follower>>, hotkeys_factory: HotkeysFactory,
               opener: Opener, runner: Runner) -> Self {
        SidePanel {
            events: events.unwrap_or_default(),
            follower: follower.unwrap_or_else(|| Arc::new(DockFollower::default())),
            hotkeys_factory, opener, runner,
            inner: Mutex::new(Inner { hotkeys: None, process: None, window_reason: Some("side_panel_not_started".into()) }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn dock_snapshot(&self) -> Value {
        let reason = self.lock().window_reason.clone();
        json!({"hotkeys": self.events.snapshot(), "window": self.follower.last(), "window_reason": reason})
    }

    pub fn claim_hotkey(&self, sequence: &Value) -> Value {
        self.events.claim(sequence, 3.)
    }

    pub fn start_hotkeys(&self, on_stop_everything: StopEverything) -> Value {
        let hotkeys = (self.hotkeys_factory)(Arc::clone(&self.events), on_stop_everything);
        let registered = hotkeys.start();
        self.lock().hotkeys = Some(hotkeys);
        registered
    }

    pub fn open(&self, base_url: &str) -> bool {
        let process = (self.opener)(base_url.trim_end_matches('/'));
        let opened = process.is_some();
        {
            let mut inner = self.lock();
            inner.process = process;
            inner.window_reason = if opened { None } else { Some("wingman_app_not_built".into()) };
        }
        self.follower.start();
        opened
    }

    pub fn close(&self) {
        let mut inner = self.lock();
        if let Some(hotkeys) = &inner.hotkeys {
            hotkeys.stop(2.);
        }
        self.follower.stop(2.);
        if let Some(process) = inner.process.as_mut()
            && process.poll().is_none() {
            // The app's launcher runs the app as its child: end the whole tree.
            (self.runner)(&["taskkill", "/T", "/F", "/PID", &process.pid().to_string()].map(String::from));
        }
    }
}
