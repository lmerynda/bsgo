//! test_side_panel.py without real windows (placement, follower, app start/close,
//! hotkey routing), plus the hotkey message loop on its own thread. RouteTests need the
//! HTTP server (observer_ui) and are not ported here.

use bsgo::dock_window::{DockFollower, DockWin32, GAME_TITLE, PANEL_TITLE, Rect, dock_placement, open_panel};
use bsgo::hotkeys::{GlobalHotkeys, HotkeyEvents, StopEverything};
use bsgo::side_panel::{Follower, PanelProcess, SidePanel};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const LEFT: Rect = (0, 0, 2560, 1392);
const RIGHT: Rect = (2560, 0, 5120, 1392);

#[test]
fn panel_takes_the_right_edge_of_the_games_screen() {
    // Windowed game on the left screen: the panel stays on that screen, full work height.
    assert_eq!(dock_placement(Some((100, 50, 2000, 1200)), &[LEFT, RIGHT], 300), Ok((2260, 0, 300, 1392, "beside_right")));
    // Game on the right screen: never jump to the neighbouring screen.
    assert_eq!(dock_placement(Some((2560, 0, 5120, 1440)), &[LEFT, RIGHT], 300), Ok((4820, 0, 300, 1392, "over_game")));
}

#[test]
fn a_game_reaching_the_edge_is_overlapped_and_height_never_exceeds_the_screen() {
    let (x, y, width, height, mode) = dock_placement(Some((0, 0, 2560, 1440)), &[LEFT], 300).unwrap();
    assert_eq!((x, y, width, height, mode), (2260, 0, 300, 1392, "over_game"));
    assert!(y + height <= LEFT.3);
}

#[test]
fn without_a_game_the_panel_waits_on_the_primary_monitor() {
    assert_eq!(dock_placement(None, &[LEFT, RIGHT], 300), Ok((2260, 0, 300, 1392, "waiting")));
    assert_eq!(dock_placement(None, &[], 300).unwrap_err().0, "monitor_work_areas_required");
}

#[test]
fn placement_boundaries() {
    // A game touching no screen at all: the first screen wins (Python max keeps the first).
    assert_eq!(dock_placement(Some((-900, -900, -800, -800)), &[RIGHT, LEFT], 300), Ok((4820, 0, 300, 1392, "beside_right")));
    // Equal overlap on both screens: the first listed screen.
    assert_eq!(dock_placement(Some((2460, 0, 2660, 100)), &[LEFT, RIGHT], 300).unwrap().0, 2260);
    // A panel wider than the screen is clipped to it; a zero width sits at the right edge.
    assert_eq!(dock_placement(None, &[(0, 0, 200, 100)], 640), Ok((0, 0, 200, 100, "waiting")));
    assert_eq!(dock_placement(None, &[LEFT], 0), Ok((2560, 0, 0, 1392, "waiting")));
    // A game ending exactly at the panel's left edge does not overlap it.
    assert_eq!(dock_placement(Some((0, 0, 2260, 1392)), &[LEFT], 300).unwrap().4, "beside_right");
    assert_eq!(dock_placement(Some((0, 0, 2261, 1392)), &[LEFT], 300).unwrap().4, "over_game");
}

#[derive(Default)]
struct Calls {
    placed: Vec<(isize, (i32, i32, i32, i32))>,
    layers: Vec<String>,
    handed: Vec<(isize, Option<isize>)>,
}

struct World {
    panel: Option<isize>,
    game_rect: Option<Rect>,
    factor: f64,
    panel_rect: Option<Rect>,
    calls: Calls,
}

#[derive(Clone)]
struct FakeWin32(Arc<Mutex<World>>);

impl FakeWin32 {
    fn new(panel: Option<isize>, scale: f64) -> FakeWin32 {
        // A fresh window, not yet docked.
        FakeWin32(Arc::new(Mutex::new(World { panel, game_rect: Some((0, 0, 2560, 1440)), factor: scale,
                                              panel_rect: Some((0, 0, 10, 10)), calls: Calls::default() })))
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

impl DockWin32 for FakeWin32 {
    fn scale(&self, _hwnd: Option<isize>) -> f64 {
        self.world().factor
    }

    fn per_monitor_dpi(&self) -> isize {
        0
    }

    fn restore_dpi(&self, _previous: isize) {}

    fn find(&self, title: &str) -> Option<isize> {
        let world = self.world();
        match title {
            PANEL_TITLE => world.panel,
            GAME_TITLE => world.game_rect.map(|_| 9),
            other => panic!("unexpected title {other}"),
        }
    }

    fn rect(&self, hwnd: Option<isize>) -> Option<Rect> {
        let world = self.world();
        if hwnd == Some(9) { world.game_rect } else if hwnd.is_some() && hwnd == world.panel { world.panel_rect } else { None }
    }

    fn monitors(&self) -> Vec<Rect> {
        vec![LEFT, RIGHT]
    }

    fn place(&mut self, hwnd: isize, x: i32, y: i32, width: i32, height: i32, layer: &str) -> bool {
        let mut world = self.world();
        world.calls.placed.push((hwnd, (x, y, width, height)));
        world.calls.layers.push(layer.into());
        world.panel_rect = Some((x, y, x + width, y + height));
        true
    }

    fn hand_back(&mut self, panel: isize, game: Option<isize>) -> bool {
        self.world().calls.handed.push((panel, game));
        true
    }
}

fn follower(win32: &FakeWin32, width: i32) -> DockFollower {
    DockFollower::new(0.5, Some(Box::new(win32.clone())), width)
}

#[test]
fn tick_snaps_panel_with_display_scaling() {
    let win32 = FakeWin32::new(Some(7), 1.5);
    let state = follower(&win32, 320).tick();
    // 320 CSS px at 150% is 480 physical px, on the game's own screen.
    assert_eq!(win32.world().calls.placed, vec![(7, (2080, 0, 480, 1392))]);
    assert_eq!(state, json!({"panel": true, "game": true, "mode": "over_game", "rect": [2080, 0, 480, 1392]}));
}

#[test]
fn scaled_width_rounds_half_to_even_like_python() {
    // 641 at 150% is 961.5: Python's round() gives 962 (even), not 961.
    let win32 = FakeWin32::new(Some(7), 1.5);
    win32.world().game_rect = None;
    follower(&win32, 641).tick();
    assert_eq!(win32.world().calls.placed, vec![(7, (2560 - 962, 0, 962, 1392))]);
}

#[test]
fn follows_the_game_until_the_user_moves_the_panel() {
    let win32 = FakeWin32::new(Some(7), 1.);
    let follower = follower(&win32, 320);
    follower.tick();
    win32.world().game_rect = Some((100, 0, 2000, 1200));
    follower.tick();
    assert_eq!(win32.world().calls.placed.len(), 2); // same screen edge, only the layer changes
    follower.tick();
    assert_eq!(win32.world().calls.placed.len(), 2);
    // Dragged onto the second monitor: left there, even when the game moves.
    win32.world().panel_rect = Some((3000, 100, 3320, 1000));
    assert_eq!(follower.tick(), json!({"panel": true, "game": true, "mode": "undocked", "rect": [3000, 100, 3320, 1000]}));
    assert!(follower.released());
    win32.world().game_rect = Some((2560, 0, 5120, 1440));
    follower.tick();
    assert_eq!(win32.world().calls.placed.len(), 2);
    // Closing and reopening the panel docks the new window again.
    win32.world().panel = None;
    follower.tick();
    win32.world().panel = Some(8);
    assert_eq!(follower.tick()["mode"], "over_game");
    assert_eq!(*win32.world().calls.placed.last().unwrap(), (8, (4800, 0, 320, 1392)));
}

#[test]
fn one_monitor_puts_the_panel_behind_the_game_once() {
    // The game fills the only screen: the panel goes behind it (captures see the game),
    // and is not pushed back again after the user raises it.
    let win32 = FakeWin32::new(Some(7), 1.);
    let follower = follower(&win32, 320);
    follower.tick();
    follower.tick();
    assert_eq!(win32.world().calls.layers, vec!["bottom"]);
    // A new panel takes the keyboard on launch: it goes back to the game once.
    assert_eq!(win32.world().calls.handed, vec![(7, Some(9))]);
    // Minimised (no rectangle): never placed, never handed focus.
    let rect = win32.world().panel_rect.take();
    follower.tick();
    let placed = win32.world().calls.placed.len();
    let handed = win32.world().calls.handed.len();
    assert_eq!((placed, handed), (1, 1));
    win32.world().panel_rect = rect;
    // A windowed game leaves the edge free: the panel docks on top beside it.
    win32.world().game_rect = Some((100, 0, 2000, 1200));
    follower.tick();
    assert_eq!(win32.world().calls.layers, vec!["bottom", "topmost"]);
    assert_eq!(win32.world().calls.placed.len(), 2); // same rectangle, new layer
    // No game: an ordinary window waiting on the primary screen.
    win32.world().game_rect = None;
    follower.tick();
    assert_eq!(win32.world().calls.layers.last().unwrap(), "normal");
}

#[test]
fn missing_panel_is_never_placed() {
    let win32 = FakeWin32::new(None, 1.5);
    assert_eq!(follower(&win32, 640).tick()["panel"], false);
    assert!(win32.world().calls.placed.is_empty());
}

#[test]
fn follower_thread_ticks_until_stopped_and_starts_once() {
    let win32 = FakeWin32::new(Some(7), 1.);
    let follower = DockFollower::new(0.01, Some(Box::new(win32.clone())), 320);
    assert_eq!(follower.last(), json!({"panel": false, "game": false, "mode": null, "rect": null}));
    follower.start();
    follower.start();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while follower.last()["panel"] != true && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(follower.last()["mode"], "over_game");
    follower.stop(2.);
    assert!(!follower.thread_alive());
    assert_eq!(win32.world().calls.placed.len(), 1);
}

fn scratch(name: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("bsgo-side-panel-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

#[test]
fn open_panel_starts_the_native_app_on_the_dashboard() {
    let directory = scratch("open");
    let app = directory.join("Wingman.exe");
    std::fs::write(&app, b"").unwrap();
    let mut seen = None;
    let started = open_panel("http://127.0.0.1:1", &app, |args| -> Result<&str, ()> {
        seen = Some(args);
        Ok("process")
    });
    assert_eq!(started, Ok(Some("process")));
    assert_eq!(seen.unwrap(), vec![app.display().to_string(), "http://127.0.0.1:1".to_string()]);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn an_unbuilt_app_opens_nothing() {
    let directory = scratch("unbuilt");
    let started = open_panel("http://127.0.0.1:1", &directory.join("Wingman.exe"), |_| -> Result<(), ()> {
        panic!("popen must not be called")
    });
    assert_eq!(started, Ok(None));
    std::fs::remove_dir_all(directory).unwrap();
}

struct FakeProcess(u32, Option<i32>);

impl PanelProcess for FakeProcess {
    fn pid(&self) -> u32 {
        self.0
    }

    fn poll(&mut self) -> Option<i32> {
        self.1
    }
}

#[derive(Default)]
struct FakeFollower {
    calls: Mutex<Vec<&'static str>>,
}

impl Follower for FakeFollower {
    fn last(&self) -> Value {
        json!({"panel": false})
    }

    fn start(&self) {
        self.calls.lock().unwrap().push("start");
    }

    fn stop(&self, _timeout: f64) {
        self.calls.lock().unwrap().push("stop");
    }
}

fn panel(exit: Option<i32>, built: bool, ran: Arc<Mutex<Vec<Vec<String>>>>, follower: Arc<FakeFollower>,
         urls: Arc<Mutex<Vec<String>>>) -> SidePanel {
    SidePanel::new(None, Some(follower),
        Box::new(|_, _| panic!("no hotkeys in this test")),
        Box::new(move |url| {
            urls.lock().unwrap().push(url.into());
            built.then(|| Box::new(FakeProcess(4321, exit)) as Box<dyn PanelProcess>)
        }),
        Box::new(move |args| ran.lock().unwrap().push(args.to_vec())))
}

#[test]
fn closing_ends_the_apps_whole_process_tree() {
    let (ran, follower, urls) = (Arc::default(), Arc::new(FakeFollower::default()), Arc::default());
    let panel = panel(None, true, Arc::clone(&ran), Arc::clone(&follower), Arc::clone(&urls));
    assert_eq!(panel.dock_snapshot()["window_reason"], "side_panel_not_started");
    assert!(panel.open("http://127.0.0.1:1/"));
    assert_eq!(*urls.lock().unwrap(), vec!["http://127.0.0.1:1"]);
    assert_eq!(panel.dock_snapshot()["window_reason"], Value::Null);
    panel.close();
    assert_eq!(*ran.lock().unwrap(), vec![vec!["taskkill", "/T", "/F", "/PID", "4321"]]);
    assert_eq!(*follower.calls.lock().unwrap(), vec!["start", "stop"]);
}

#[test]
fn an_exited_app_is_not_killed_and_an_unbuilt_app_is_reported() {
    let (ran, follower, urls) = (Arc::default(), Arc::new(FakeFollower::default()), Arc::default());
    let exited = panel(Some(0), true, Arc::clone(&ran), Arc::clone(&follower), Arc::clone(&urls));
    exited.open("http://127.0.0.1:1//");
    exited.close();
    assert!(ran.lock().unwrap().is_empty());
    let unbuilt = panel(None, false, Arc::clone(&ran), follower, urls);
    assert!(!unbuilt.open("http://127.0.0.1:1"));
    let snapshot = unbuilt.dock_snapshot();
    assert_eq!((&snapshot["window_reason"], &snapshot["window"]), (&json!("wingman_app_not_built"), &json!({"panel": false})));
    unbuilt.close();
    assert!(ran.lock().unwrap().is_empty());
}

fn stop_returning(outcome: Result<Value, String>) -> (StopEverything, Arc<AtomicU64>) {
    let calls = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&calls);
    (Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        outcome.clone()
    }), calls)
}

#[test]
fn f8_stops_everything_in_the_core_and_other_keys_are_only_requests() {
    let events = Arc::new(HotkeyEvents::new(Box::new(|| 5.)));
    let (stop, calls) = stop_returning(Ok(json!({"reason": "stopping"})));
    let hotkeys = GlobalHotkeys::new(Arc::clone(&events), stop);
    let pressed = hotkeys.handle("F8");
    assert_eq!((&pressed["action"], &pressed["outcome"]), (&json!("stop_everything"), &json!("stopping")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let last = hotkeys.handle("F9");
    assert_eq!(last, json!({"sequence": 2, "key": "F9", "action": "scan_view", "at": 5.0, "outcome": null}));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(events.snapshot(), json!({"sequence": 2, "last": last,
        "registered": {"F8": null, "F9": null, "F10": null, "F11": null},
        "actions": {"F8": "stop_everything", "F9": "scan_view", "F10": "approach", "F11": "auto_scan"},
        "server_monotonic": 5.0}));
    // An outcome without a reason (or not a dict) records no outcome.
    let (stop, _) = stop_returning(Ok(json!(["stopping"])));
    assert_eq!(GlobalHotkeys::new(Arc::clone(&events), stop).handle("F8")["outcome"], Value::Null);
}

#[test]
fn each_press_is_claimed_by_exactly_one_panel() {
    let now = Arc::new(AtomicU64::new(10f64.to_bits()));
    let clock = Arc::clone(&now);
    let events = HotkeyEvents::new(Box::new(move || f64::from_bits(clock.load(Ordering::SeqCst))));
    assert_eq!(events.claim(&json!(1), 3.)["reason"], "hotkey_press_superseded");
    events.record("F9", None);
    assert_eq!(events.claim(&json!(1), 3.), json!({"accepted": true, "reason": "hotkey_press_claimed", "action": "scan_view"}));
    assert_eq!(events.claim(&json!(1), 3.)["reason"], "hotkey_press_already_handled");
    events.record("F10", None);
    assert_eq!(events.claim(&json!(1), 3.)["reason"], "hotkey_press_superseded");
    now.store(14f64.to_bits(), Ordering::SeqCst);
    assert_eq!(events.claim(&json!(2), 3.)["reason"], "hotkey_press_expired");
    for bad in [json!(true), json!("2"), Value::Null, json!(2.0), json!(-2)] {
        assert_eq!(events.claim(&bad, 3.)["accepted"], false, "{bad}");
    }
    // Exactly max_age old is still claimable; a press from the future is not.
    now.store(13f64.to_bits(), Ordering::SeqCst);
    assert_eq!(events.claim(&json!(2), 3.)["accepted"], true);
    events.record("F11", None);
    now.store(9f64.to_bits(), Ordering::SeqCst);
    assert_eq!(events.claim(&json!(3), 3.)["reason"], "hotkey_press_expired");
}

#[test]
fn failing_stop_everything_is_reported_not_raised() {
    let (stop, _) = stop_returning(Err("RuntimeError".into()));
    let hotkeys = GlobalHotkeys::new(Arc::new(HotkeyEvents::default()), stop);
    assert_eq!(hotkeys.handle("F8")["outcome"], "stop_everything_failed:RuntimeError");
}

/// The real message loop: it registers (or fails to register, if another process holds
/// the keys) F8-F11, routes WM_HOTKEY posted to its own thread, and ends on stop. No
/// key is pressed or sent.
#[cfg(windows)]
#[test]
fn message_loop_routes_hotkey_messages_and_stops() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
    let events = Arc::new(HotkeyEvents::new(Box::new(|| 5.)));
    let (stop, calls) = stop_returning(Ok(json!({"reason": "stopping"})));
    let hotkeys = Arc::new(GlobalHotkeys::new(Arc::clone(&events), stop));
    let registered = hotkeys.start();
    assert!(registered.as_object().unwrap().values().all(Value::is_boolean), "{registered}");
    assert_eq!(registered.as_object().unwrap().keys().collect::<Vec<_>>(), ["F8", "F9", "F10", "F11"]);
    let thread = hotkeys.thread_id().unwrap();
    for id in [1usize, 3, 9] {
        // SAFETY: posts to the hotkey thread this test started.
        unsafe { PostThreadMessageW(thread, bsgo::hotkeys::WM_HOTKEY, WPARAM(id), LPARAM(0)).unwrap() };
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while events.snapshot()["sequence"] != 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(hotkeys.stop(2.));
    let snapshot = events.snapshot();
    assert_eq!((&snapshot["sequence"], &snapshot["last"]["key"]), (&json!(2), &json!("F10")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
