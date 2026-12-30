//! Command-line client for the running Wingman dashboard (`wingman.py`).
//!
//! Every command goes through the dashboard's own HTTP API, so the same checks the
//! panel applies (ownership, still-scene tokens, delivery gates) still hold.
//!
//!   wingman status            # phase, game, control, routines, key fields
//!   wingman shot out.png      # screenshot of the game's client area
//!   wingman fit | retry | stop-everything
//!   wingman repair [on|off]            # show or set auto-repair (every farm)
//!   wingman restock [on|off]           # show or set rocket ammo restock (every farm)
//!   wingman handover [on|off]          # show or set: failed runs go to a Claude Code session
//!   wingman resources [Water Titanium]  # show or set what Auto-mine takes
//!   wingman start scan_selected [--wait 20]
//!   wingman start gemino_farm      # Spectris farm on blue NPCs of any HP
//!   wingman start hatir_farm       # the same in place in Hatir, in any gear
//!   wingman start bonamist_farm    # Spectris farm on Bonamist's one platform and its drones
//!   wingman start serpentos_farm   # Spectris farm on yellow drones and blue NPCs up to 4000 HP, one at a time
//!   wingman stop auto_scan_selected
//!   wingman start ship_change --ship Hel   # beacon jump, dock, command the Hel, undock
//!   wingman jump hatir     # galaxy-map jumps, hop by hop, to the sector's beacon
//!   wingman start fly_to --spot gemino_farm   # to the farm spot, by the sector map's coordinates
//!   wingman switch gemino_farm   # stop what runs, change ship if needed, jump, fly to the spot, start
//!   wingman switch exrun_drones  # Fenrir, jump to Exrun, climb over the belt, face the centre and farm
//!       # which ship each activity flies: dashboard/config/activity-ships.json
//!   wingman day [status]   # the day (dashboard/config/day.json): timed switches in a row, run in the dashboard
//!   wingman incidents [--wait SECONDS]   # recent incidents; --wait: stand by as the operator until one
//!       # opens (0: no limit), print it and exit; the poll tells Wingman a Claude operator is attached
//!   wingman incident claim ID | wingman incident resolve ID --note "what was done"
//!   wingman ship stop                  # throttle to zero (PageDown)
//!   wingman log [--last 50] [--run RUN_ID] [--why] [--file PATH]
//!       # the event log (event_log); --why: how the last run ended (manual or auto, and the
//!       # cause) and the events leading up to it. Reads the files only: works with the dashboard down.
//!
//! Deviations: HTTP is a small std::net HTTP/1.1 client (urllib's), for the dashboard's
//! http:// address only; `Wingman::focuser` replaces `focus` where tests patched it; `main`
//! takes the arguments and returns the exit code, for the binary to call; argparse's own
//! messages are not copied word for word (an unknown choice still exits 2).

use crate::activities::{ACTIVITIES, Client};
use crate::event_log;
use crate::exception::Exception;
use crate::manual_assist::TOKENLESS;
use crate::pyjson;
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PORT: u16 = 8765;
pub const FIELDS: [&str; 11] = ["asteroid_selected", "target_identity", "distance", "target_current_hp", "target_max_hp",
                                "speed", "hull_current", "hull_max", "selected_marker_scan_state", "selected_scan_resource",
                                "selection_track_id"];
/// Approach needs its own corridor/heading checks; scanning only needs the still-scene one.
pub const ASSESSMENT: &[(&str, &[&str])] = &[("approach_current_target", &["clear_corridor", "aligned_heading",
                                                                           "safe_stopped_scene", "flight_point"])];
pub const SHELL_MENUS: [&str; 2] = ["searchhost.exe", "startmenuexperiencehost.exe"];

/// The launcher records its URL here (as restart-dashboard.ps1 and the shortcut read it).
pub fn listener() -> PathBuf {
    crate::escalate::repo().join("logs").join("mining").join("dashboard-launcher").join("listener.json")
}

/// Spectris farm presets, as the panel's farm modes send them: their request's options.
pub fn farm(routine: &str) -> Option<Value> {
    match routine {
        // Seekers (825 HP) and Hunters (1650 HP) orbit inside alpha. Keep all six launchers
        // on one until it drops. The higher-HP platforms and blue ships are outside this run.
        "exrun_drones" => Some(json!({"targets": ["Drones"], "prey": "yellow", "max_hp": 2000,
                                     "one_at_a_time": true, "farm_set_slots": [2, 3, 4, 5, 6, 7]})),
        // Gemino: blue NPCs of any HP, 15 rockets each, then the next (the user 2026-12-25: firing
        // enough and moving on kills sooner, and they respawn sooner). The budget's 0.8 rockets/s
        // needs the farm gear's six launchers: with the PvP set on (three launchers) the plate dropped
        // 0.21/s and 245 targets were engaged for 74 kills.
        // Its gear (the Fenrir's farm set): warheads in 2-7 on one pool, its own missile in 1 and 8.
        "gemino_farm" => Some(json!({"targets": ["Drones"], "prey": "blue", "max_hp": 1000000, "farm_set_slots": [2, 3, 4, 5, 6, 7]})),
        // Hatir, by the outpost with the squad: Gemino's targets in whatever fit the user flies. Live
        // 2026-12-29 the gear check ended the run over three launchers and five guns.
        "hatir_farm" => Some(json!({"targets": ["Drones"], "prey": "blue", "max_hp": 1000000})),
        // Spectris (the user 2026-12-23): "farming platforms and if platforms are waiting to be
        // respawned then drones with 8XX hp"; its 1650-HP drones are passed over.
        "spectris_farm" => Some(json!({"targets": ["Platforms", "Drones"], "prey": "yellow", "max_hp": 900})),
        // Bonamist: one Medium Interdiction Platform (4250 HP, 500 shield) and yellow drones. Live
        // (2026-11-24) the drones were High-Efficiency Hunter Drones of 1650 HP, over the default 1000.
        "bonamist_farm" => Some(json!({"targets": ["Platforms", "Drones"], "prey": "yellow", "max_hp": 2000, "platform_hp": 4250})),
        // Serpentos (the user 2026-12-14): drones and blue NPCs, one at a time, so a dangerous sector
        // is not aggroed by rockets left on several targets; nothing over 4000 HP (large ships).
        "serpentos_farm" => Some(json!({"targets": ["Drones"], "prey": "both", "max_hp": 4000, "one_at_a_time": true})),
        _ => None,
    }
}

/// The running dashboard's base URL, without a trailing slash.
pub fn dashboard_url(port: Option<u16>, listener: &Path) -> String {
    let port = match port {
        Some(port) => port,
        None => {
            let url = std::fs::read_to_string(listener).ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|v| v.get("url").and_then(Value::as_str).map(|u| u.trim_end_matches('/').to_string()));
            if let Some(url) = url {
                return url;
            }
            PORT
        }
    };
    format!("http://127.0.0.1:{port}")
}

/// Whether the Windows Start or Search menu holds the foreground.
#[cfg(windows)]
pub fn shell_menu_in_front() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
                                            QueryFullProcessImageNameW};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries with valid out-pointers; the process handle is closed below.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut name = [0u16; 512];
        let mut size = 512u32;
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(name.as_mut_ptr()), &mut size);
        let _ = CloseHandle(process);
        if read.is_err() {
            return false;
        }
        let path = String::from_utf16_lossy(&name[..size as usize]);
        let file = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        SHELL_MENUS.contains(&file.as_str())
    }
}

#[cfg(not(windows))]
pub fn shell_menu_in_front() -> bool {
    false
}

/// One HTTP exchange with the dashboard: (status, body).
fn exchange(base: &str, method: &str, path: &str, body: Option<&[u8]>, timeout: f64) -> Result<(u16, Vec<u8>), Exception> {
    let unreachable = |error: &dyn std::fmt::Display| Exception::new("URLError", format!("<urlopen error {error}>"));
    let host = base.strip_prefix("http://").ok_or_else(|| Exception::new("URLError", format!("<urlopen error unknown url type: {base}>")))?;
    let host = host.split('/').next().unwrap_or(host);
    let address = std::net::ToSocketAddrs::to_socket_addrs(host).map_err(|e| unreachable(&e))?
        .next().ok_or_else(|| unreachable(&"no address"))?;
    let wait = Duration::from_secs_f64(timeout);
    let mut stream = std::net::TcpStream::connect_timeout(&address, wait).map_err(|e| unreachable(&e))?;
    let timed_out = |e: std::io::Error| Exception::new("TimeoutError", e.to_string());
    stream.set_read_timeout(Some(wait)).map_err(timed_out)?;
    stream.set_write_timeout(Some(wait)).map_err(timed_out)?;
    let mut request = format!("{method} {path} HTTP/1.1\r\nAccept-Encoding: identity\r\nHost: {host}\r\nUser-Agent: wingman\r\nConnection: close\r\n");
    if let Some(body) = body {
        request += &format!("Content-Length: {}\r\nContent-Type: application/json\r\nOrigin: {base}\r\n", body.len());
    }
    request += "\r\n";
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(body.unwrap_or_default());
    stream.write_all(&bytes).map_err(timed_out)?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).map_err(timed_out)?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| Exception::new("RemoteDisconnected", "Remote end closed connection without response"))?;
    let head = String::from_utf8_lossy(&response[..split]).to_string();
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok())
        .ok_or_else(|| Exception::new("BadStatusLine", head.lines().next().unwrap_or_default().to_string()))?;
    let length = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok()));
    let mut body = response[split + 4..].to_vec();
    if let Some(length) = length {
        body.truncate(length);
    }
    Ok((status, body))
}

fn parse(body: &[u8]) -> Result<Value, Exception> {
    serde_json::from_slice(body).map_err(|e| Exception::new("JSONDecodeError", e.to_string()))
}

fn get(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn truthy(value: &Value) -> bool {
    crate::manual_assist::truthy(Some(value))
}

/// `x or {}`.
fn or_empty(value: Value) -> Value {
    if truthy(&value) { value } else { json!({}) }
}

/// `start(...)`'s keyword arguments.
#[derive(Debug, Clone, Default)]
pub struct Start {
    pub resources: Option<Vec<String>>,
    pub targets: Option<Vec<String>>,
    pub prey: Option<String>,
    pub max_hp: Option<i64>,
    /// Auto-mine: scan this many rocks at a spot before choosing one (0 or none: mine the first).
    pub survey: Option<i64>,
    /// Auto-mine: stay where the ship is (no jumps or moves).
    pub in_place: bool,
    pub ship: Option<String>,
    pub sector: Option<String>,
    /// fly_to: the activity whose farm spot to fly to.
    pub spot: Option<String>,
    pub steps: Option<Value>,
    pub ops: Option<Value>,
    pub stay: bool,
    pub undock: bool,
}

impl Start {
    /// The keyword arguments a `Client::start` caller passed.
    pub fn from_request(request: &Map<String, Value>) -> Start {
        let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_string);
        let list = |key: &str| request.get(key).and_then(Value::as_array)
            .map(|items| items.iter().map(pyjson::py_str).collect::<Vec<_>>());
        Start { resources: list("resources"), targets: list("targets"), prey: text("prey"),
                max_hp: request.get("max_hp").and_then(Value::as_i64), survey: request.get("survey").and_then(Value::as_i64),
                in_place: request.get("in_place").is_some_and(truthy), ship: text("ship"), sector: text("sector"), spot: text("spot"),
                steps: request.get("steps").cloned().filter(|v| !v.is_null()), ops: request.get("ops").cloned().filter(|v| !v.is_null()),
                stay: request.get("stay").is_some_and(truthy), undock: request.get("undock").is_some_and(truthy) }
    }
}

pub type Focuser = Box<dyn Fn() -> bool + Send + Sync>;

pub struct Wingman {
    pub base: String,
    /// Stands in for `focus` (tests: the one call into the real desktop).
    pub focuser: Option<Focuser>,
}

impl Wingman {
    pub fn new(port: Option<u16>) -> Self {
        Wingman { base: dashboard_url(port, &listener()), focuser: None }
    }

    pub fn get(&self, path: &str) -> Result<Value, Exception> {
        let (status, body) = exchange(&self.base, "GET", path, None, 5.0)?;
        if !(200..300).contains(&status) {
            let reason = crate::http::reason_phrase(status).0;
            return Err(Exception::new("HTTPError", format!("HTTP Error {status}: {reason}")));
        }
        parse(&body)
    }

    /// A POST's JSON reply, an error status's too.
    pub fn post(&self, path: &str, body: &Value) -> Result<Value, Exception> {
        let text = pyjson::dumps(body, pyjson::DEFAULT).map_err(|_| Exception::value("Out of range float values are not JSON compliant"))?;
        let (_, reply) = exchange(&self.base, "POST", path, Some(text.as_bytes()), 8.0)?;
        parse(&reply)
    }

    pub fn status(&self) -> Result<Value, Exception> {
        let (s, a) = (self.get("/api/startup")?, self.get("/api/manual-actions")?);
        let fields = or_empty(get(&or_empty(get(&a, "current_observation")), "fields"));
        let game = or_empty(get(&s, "game"));
        let mut routines = Map::new();
        for (name, r) in or_empty(get(&a, "routines")).as_object().into_iter().flatten() {
            let picked: Map<String, Value> = ["active", "ready", "reason", "state", "phase", "waiting_for", "result", "error"].iter()
                .filter_map(|k| r.get(*k).filter(|v| !v.is_null()).map(|v| (k.to_string(), v.clone()))).collect();
            routines.insert(name.clone(), Value::Object(picked));
        }
        let shown: Map<String, Value> = FIELDS.iter().filter_map(|k| fields.get(*k).map(|f| (k.to_string(), field_value(f)))).collect();
        let game: Map<String, Value> = ["pid", "client_size", "screen_origin", "window_attached", "observation_reason"].iter()
            .map(|k| (k.to_string(), get(&game, k))).collect();
        Ok(json!({"phase": get(&s, "phase"), "reason": get(&s, "reason"), "game": game, "owner": get(&a, "ownership"),
                  "mining_resources": get(&a, "mining_resources"), "auto_repair": get(&a, "auto_repair"),
                  "ammo_restock": get(&a, "ammo_restock"), "routines": routines, "fields": shown}))
    }

    /// Show or set the auto-repair switch (every farm reads it on each check).
    pub fn repair(&self, state: Option<&str>) -> Result<Value, Exception> {
        match state {
            Some(state) => self.post("/api/auto-repair", &json!({"enabled": state == "on"})),
            None => self.get("/api/auto-repair"),
        }
    }

    /// Show or set the rocket ammo restock switch (every farm reads it on each check).
    pub fn restock(&self, state: Option<&str>) -> Result<Value, Exception> {
        match state {
            Some(state) => self.post("/api/ammo-restock", &json!({"enabled": state == "on"})),
            None => self.get("/api/ammo-restock"),
        }
    }

    /// The incidents beside the runs (incidents.rs), where the dashboard writes them.
    pub fn incidents(&self) -> Result<crate::incidents::Incidents, Exception> {
        let root = self.get("/api/startup")?;
        let root = root.get("runs_root").and_then(Value::as_str).ok_or_else(|| Exception::new("KeyError", "'runs_root'"))?;
        Ok(crate::incidents::Incidents::new(Path::new(root).join("incidents.json"), None))
    }

    /// Show or set the hand-over of failed runs to Claude Code (escalate).
    pub fn handover(&self, state: Option<&str>) -> Result<Value, Exception> {
        let root = self.get("/api/startup")?;
        let root = root.get("runs_root").and_then(Value::as_str).ok_or_else(|| Exception::new("KeyError", "'runs_root'"))?;
        let hand = crate::escalate::Escalation::new(Path::new(root).join("claude-hand-over.json"), None, None, None, None);
        let mut data = match state {
            Some(state) => hand.set_enabled(state == "on"),
            None => hand.state(),
        };
        let sessions = data.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default();
        data.insert("sessions".into(), json!(sessions[sessions.len().saturating_sub(3)..]));
        data.insert("open".into(), json!("claude agents lists the sessions; claude attach <id> opens one"));
        Ok(Value::Object(data))
    }

    /// The resources Auto-mine takes, the dashboard's one selection (the panel's toggles show
    /// it); `names` sets it first.
    pub fn resources(&self, names: &[String]) -> Result<Value, Exception> {
        if names.is_empty() {
            return self.get("/api/mining-resources");
        }
        self.post("/api/mining-resources", &json!({"resources": names}))
    }

    /// Bring the game to the front, as it is when F9-F11 are pressed in game.
    pub fn focus(&self) -> Result<bool, Exception> {
        if let Some(focuser) = &self.focuser {
            return Ok(focuser());
        }
        let hwnd = get(&or_empty(get(&self.get("/api/startup")?, "game")), "hwnd");
        let Some(hwnd) = hwnd.as_i64().filter(|h| *h != 0) else { return Ok(false) };
        Ok(bring_forward(hwnd as isize))
    }

    /// The routine that owns game input now, or None.
    pub fn running(&self) -> Result<Option<String>, Exception> {
        let actions = self.get("/api/manual-actions")?;
        Ok(or_empty(get(&actions, "ownership")).get("owner").and_then(Value::as_str).map(str::to_string))
    }

    /// Until `routine` is no longer arming/active/stopping (its state), or None at the deadline.
    pub fn wait_poll(&self, routine: &str, seconds: f64, poll: f64) -> Result<Option<Value>, Exception> {
        let deadline = crate::clock::monotonic() + seconds;
        while crate::clock::monotonic() < deadline {
            std::thread::sleep(Duration::from_secs_f64(poll));
            let r = or_empty(get(&or_empty(get(&self.get("/api/manual-actions")?, "routines")), routine));
            let state = get(&r, "state");
            if !truthy(&get(&r, "active")) && !["arming", "active", "stopping"].iter().any(|s| state == json!(s)) {
                return Ok(Some(r));
            }
        }
        Ok(None)
    }

    /// Travel to `sector` (any part of its name), hop by hop; until it arrives or stops.
    pub fn jump_for(&self, sector: &str, seconds: f64) -> Result<Value, Exception> {
        let Some(name) = crate::galaxy_map::sector_named(Some(sector)) else {
            let mut known: Vec<&str> = crate::galaxy_map::SECTORS.iter().map(|(n, _)| *n).collect();
            known.sort();
            return Ok(json!({"accepted": false, "reason": "sector_unknown", "known": known}));
        };
        let out = self.start("travel", &Start { sector: Some(name.into()), ..Start::default() })?;
        if !truthy(&get(&out, "accepted")) {
            return Ok(json!({"accepted": get(&out, "accepted"), "reason": get(&out, "reason")}));
        }
        let result = or_empty(get(&or_empty(self.wait_poll("travel", seconds, 1.0)?.unwrap_or(Value::Null)), "result"));
        let mut merged = or_empty(get(&result, "probe_evidence")).as_object().cloned().unwrap_or_default();
        for (key, value) in result.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
            merged.insert(key.clone(), value.clone());
        }
        let reason = merged.get("reason").cloned().unwrap_or(Value::Null);
        Ok(json!({"accepted": reason == json!("arrived"), "reason": reason, "sector": name,
                  "hops": merged.get("hops").cloned().unwrap_or(Value::Null)}))
    }

    /// The activity switcher's chain (activities), driven through this client.
    pub fn switch(&self, activity: &str) -> Result<Map<String, Value>, Exception> {
        crate::activities::switch(self, activity, crate::activities::SwitchOptions::default())
    }

    pub fn start(&self, routine: &str, args: &Start) -> Result<Value, Exception> {
        let preset = farm(routine);
        let routine = if preset.is_some() { "spectris_farm" } else { routine };
        if !self.focus()? {
            return Ok(json!({"accepted": false, "reason": "game_window_not_foreground"}));
        }
        let a = self.get("/api/manual-actions")?;
        if TOKENLESS.contains(&routine) {
            let mut request = json!({});
            match routine {
                "ship_change" => {
                    request = match &args.ship {
                        Some(ship) if !ship.is_empty() => json!({"ship": ship, "undock": !args.stay}),
                        _ => json!({"dock": true, "undock": args.undock}),
                    };
                }
                "travel" => request = json!({"sector": args.sector}),
                "fly_to" => request = json!({"spot": args.spot}),
                "ui_probe" => request = json!({"steps": args.steps}),
                "gear_change" => request = json!({"ship": args.ship, "ops": args.ops}),
                "auto_mine" => {
                    if let Some(resources) = args.resources.as_ref().filter(|r| !r.is_empty()) {
                        request = json!({"resources": resources});
                    }
                    if let Some(survey) = args.survey.filter(|n| *n > 0) {
                        request["survey"] = json!(survey);
                    }
                    if args.in_place {
                        request["in_place"] = json!(true);
                    }
                }
                "spectris_farm" => {
                    let mut options = preset.unwrap_or_else(|| json!({"targets": ["Platforms", "Drones"]})).as_object().cloned().unwrap();
                    if let Some(targets) = args.targets.as_ref().filter(|t| !t.is_empty()) {
                        options.insert("targets".into(), json!(targets));
                    }
                    if let Some(prey) = args.prey.as_ref().filter(|p| !p.is_empty()) {
                        options.insert("prey".into(), json!(prey));
                    }
                    if let Some(max_hp) = args.max_hp.filter(|m| *m != 0) {
                        options.insert("max_hp".into(), json!(max_hp));
                    }
                    request = Value::Object(options);
                }
                _ => {}
            }
            return self.post("/api/manual-actions", &json!({"action": "start", "routine": routine, "request": request, "source": "cli"}));
        }
        let context_key = if ["scan_nearby_unscanned", "scan_field"].contains(&routine) { "visible_assessment_context" } else { "assessment_context" };
        let context = or_empty(get(&a, context_key));
        let now = get(&a, "server_monotonic");
        let expires = context.get("expires_at").and_then(Value::as_f64).unwrap_or(0.0);
        if !truthy(&get(&context, "token")) || !now.is_number() || now.as_f64().unwrap() >= expires {
            return Ok(json!({"accepted": false, "reason": "no_fresh_still_scene_token"}));
        }
        let checks = ASSESSMENT.iter().find(|(r, _)| *r == routine).map_or(&["safe_stopped_scene"][..], |(_, c)| *c);
        let mut request = json!({"assessment_token": get(&context, "token"),
                                 "supervisor_assessment": checks.iter().map(|k| (k.to_string(), json!(true))).collect::<Map<_, _>>()});
        if let Some(resources) = args.resources.as_ref().filter(|r| !r.is_empty()) {
            request["resources"] = json!(resources);
        }
        self.post("/api/manual-actions", &json!({"action": "start", "routine": routine, "request": request, "source": "cli"}))
    }

    pub fn stop_routine(&self, routine: &str) -> Result<Value, Exception> {
        self.post("/api/manual-actions", &json!({"action": "stop", "routine": routine, "source": "cli"}))
    }

    /// A screenshot of the game's client area (screen pixels, as ImageGrab took them).
    pub fn shot(&self, path: &str, crop: Option<[i64; 4]>) -> Result<Value, Exception> {
        let game = or_empty(get(&self.get("/api/startup")?, "game"));
        let pair = |key: &str| -> Result<(i32, i32), Exception> {
            let value = get(&game, key);
            match (value.get(0).and_then(Value::as_i64), value.get(1).and_then(Value::as_i64)) {
                (Some(a), Some(b)) => Ok((a as i32, b as i32)),
                _ => Err(Exception::new("KeyError", format!("'{key}'"))),
            }
        };
        let (origin, size) = (pair("screen_origin")?, pair("client_size")?);
        let mut image = grab(origin, size)?;
        if let Some([l, t, r, b]) = crop {
            image = crate::pil::crop(&image, l, t, r, b);
        }
        image.save(path).map_err(|e| Exception::new("OSError", e.to_string()))?;
        Ok(json!({"saved": path, "size": [image.width(), image.height()]}))
    }
}

#[cfg(windows)]
fn bring_forward(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, keybd_event};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    let handle = HWND(hwnd as *mut core::ffi::c_void);
    // Live, one try half a second after the request was sometimes refused: retry for ~3 s.
    for _ in 0..6 {
        // SAFETY: synthetic key taps and foreground calls on a window handle the dashboard reported.
        unsafe {
            if shell_menu_in_front() {
                // Live: an open Start/Search menu kept the front through every try below and
                // refused the start. Escape only closes that menu.
                keybd_event(0x1B, 0, KEYBD_EVENT_FLAGS(0), 0);
                keybd_event(0x1B, 0, KEYBD_EVENT_FLAGS(2), 0);
                std::thread::sleep(Duration::from_millis(300));
            }
            // A synthetic Alt tap lets a background process take the foreground.
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), 0);
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(2), 0);
            let _ = SetForegroundWindow(handle);
            std::thread::sleep(Duration::from_millis(500));
            if GetForegroundWindow() == handle {
                return true;
            }
        }
    }
    // Live 2026-12-23: Windows kept refusing while the user's app was in front, and the one-click
    // Gemino farm ended as game_window_not_foreground. A click on the game itself is not refused.
    crate::manual_routines::click_forward(hwnd) == Some(true)
}

#[cfg(not(windows))]
fn bring_forward(_hwnd: isize) -> bool {
    false
}

#[cfg(windows)]
fn grab(origin: (i32, i32), size: (i32, i32)) -> Result<image::RgbImage, Exception> {
    let geometry = crate::native_capture::WindowGeometry::new(0, 0, "", size, origin);
    let api = crate::native_capture::Win32;
    // Without the DPI context the desktop measures in scaled pixels: live 2026-12-20, 7680 wide for
    // 11520 real ones, so a game on the third screen failed "outside the virtual desktop".
    let rgb = api.dpi_context(|| api.capture_rgb(&geometry)).map_err(|e| Exception::new("OSError", e.to_string()))?;
    image::RgbImage::from_raw(size.0 as u32, size.1 as u32, rgb).ok_or_else(|| Exception::new("OSError", "screen grab size"))
}

#[cfg(not(windows))]
fn grab(_origin: (i32, i32), _size: (i32, i32)) -> Result<image::RgbImage, Exception> {
    Err(Exception::new("OSError", "screen grabs need Windows"))
}

impl Client for Wingman {
    fn running(&self) -> Result<Option<String>, Exception> {
        Wingman::running(self)
    }
    fn stop(&self, routine: &str) -> Result<Value, Exception> {
        self.stop_routine(routine)
    }
    fn wait(&self, routine: &str, seconds: f64) -> Result<Option<Value>, Exception> {
        self.wait_poll(routine, seconds, 1.0)
    }
    fn start(&self, routine: &str, request: Map<String, Value>) -> Result<Value, Exception> {
        Wingman::start(self, routine, &Start::from_request(&request))
    }
    fn jump(&self, sector: &str) -> Result<Value, Exception> {
        self.jump_for(sector, 900.0)
    }
}

/// Observation fields are {value, valid, reason, ...}; keep just what reads at a glance.
pub fn field_value(field: &Value) -> Value {
    match field.as_object() {
        Some(map) if map.contains_key("value") => {
            if map.get("valid").is_some_and(truthy) { map["value"].clone() } else { json!({"invalid": get(field, "reason")}) }
        }
        _ => field.clone(),
    }
}

/// The event log as terminal lines: the newest dashboard start's file, or `path`.
pub fn log(last: usize, run: Option<&str>, why: bool, path: Option<&Path>, events: Option<&Path>) -> Vec<String> {
    let files = match path {
        Some(path) => vec![path.to_path_buf()],
        None => event_log::files(events.map_or_else(|| listener().parent().unwrap().join("events"), Path::to_path_buf)),
    };
    let Some(file) = files.last() else { return vec!["no event log yet: the dashboard writes one per start".into()] };
    let mut rows = event_log::read(file);
    if let Some(run) = run.filter(|r| !r.is_empty()) {
        rows.retain(|row| row.get("run_id").and_then(Value::as_str).unwrap_or("").ends_with(run));
    }
    let mut lines = vec![format!("log: {}", file.display())];
    if why {
        match rows.iter().rev().find(|row| row.get("kind") == Some(&json!(event_log::RUN_END))) {
            Some(end_row) => {
                let end = or_empty(get(&Value::Object(end_row.clone()), "detail"));
                let text = |key: &str| pyjson::py_str(&get(&end, key));
                let stopped_by = get(&end, "stopped_by");
                let cause = get(&end, "cause");
                let shown_by = truthy(&stopped_by) && !stopped_by.as_str().zip(cause.as_str()).is_some_and(|(by, c)| by.contains(c));
                let mut line = format!("last run {} ({}): {} stop - {}", pyjson::py_str(&get(&Value::Object(end_row.clone()), "run_id")),
                                       text("routine"), text("stop").to_uppercase(), text("cause"));
                if shown_by {
                    line += &format!(" (stopped by: {})", text("stopped_by"));
                }
                if truthy(&get(&end, "routine_reason")) {
                    line += &format!("; the routine reported: {}", text("routine_reason"));
                }
                lines.push(line);
            }
            None => lines.push("no run has ended in this log".into()),
        }
        rows = event_log::why(&rows, last);
    } else {
        rows = rows[rows.len().saturating_sub(last)..].to_vec();
    }
    lines.extend(rows.iter().map(event_log::line));
    lines
}

/// Parsed command-line arguments.
struct Args {
    port: Option<u16>,
    command: String,
    rest: Vec<String>,
    options: std::collections::HashMap<String, Vec<String>>,
    flags: std::collections::HashSet<String>,
}

const VALUED: [&str; 16] = ["--port", "--wait", "--resources", "--targets", "--prey", "--max-hp", "--survey", "--ship", "--steps", "--ops",
                            "--sector", "--spot", "--last", "--run", "--file", "--note"];
const MANY: [&str; 3] = ["--resources", "--targets", "--crop"];

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args { port: None, command: String::new(), rest: Vec::new(), options: Default::default(), flags: Default::default() };
    let mut items = argv.iter().peekable();
    while let Some(item) = items.next() {
        if item.starts_with("--") && item.len() > 2 {
            let name = item.as_str();
            if VALUED.contains(&name) || MANY.contains(&name) {
                let mut values = Vec::new();
                while let Some(value) = items.peek() {
                    if value.starts_with("--") || (!values.is_empty() && !MANY.contains(&name)) {
                        break;
                    }
                    values.push(items.next().unwrap().clone());
                }
                if values.is_empty() {
                    return Err(format!("argument {name}: expected an argument"));
                }
                if name == "--port" {
                    args.port = Some(values[0].parse().map_err(|_| format!("argument --port: invalid int value: '{}'", values[0]))?);
                } else {
                    args.options.insert(name.to_string(), values);
                }
            } else if ["--why", "--stay-docked", "--undock", "--in-place"].contains(&name) {
                args.flags.insert(name.to_string());
            } else {
                return Err(format!("unrecognized arguments: {name}"));
            }
        } else if args.command.is_empty() {
            args.command = item.clone();
        } else {
            args.rest.push(item.clone());
        }
    }
    Ok(args)
}

fn choice(value: Option<&String>, name: &str, choices: &[&str]) -> Result<Option<String>, String> {
    match value {
        Some(v) if !choices.contains(&v.as_str()) => Err(format!("argument {name}: invalid choice: '{v}' (choose from {})",
            choices.iter().map(|c| format!("'{c}'")).collect::<Vec<_>>().join(", "))),
        other => Ok(other.cloned()),
    }
}

/// A JSON argument, or @file.json.
fn json_argument(text: &str) -> Result<Value, Exception> {
    let text = match text.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path).map_err(|e| Exception::new("FileNotFoundError", e.to_string()))?,
        None => text.to_string(),
    };
    serde_json::from_str(&text).map_err(|e| Exception::new("JSONDecodeError", e.to_string()))
}

const COMMANDS: [&str; 21] = ["status", "fit", "retry", "stop-everything", "closemap", "shot", "start", "stop", "repair", "restock",
                              "handover", "resources", "jump", "switch", "day", "log", "incidents", "incident", "ship", "help", "--help"];
const RESOURCES: [&str; 3] = ["Tylium", "Water", "Titanium"];

/// `python -m bsgo_offline.wingman ...`: prints the JSON reply; the exit code.
pub fn main(argv: &[String]) -> i32 {
    let args = match parse_args(argv) {
        Ok(args) if COMMANDS.contains(&args.command.as_str()) => args,
        Ok(args) if args.command.is_empty() => {
            eprintln!("wingman: error: the following arguments are required: command");
            return 2;
        }
        Ok(args) => {
            eprintln!("wingman: error: argument command: invalid choice: '{}'", args.command);
            return 2;
        }
        Err(message) => {
            eprintln!("wingman: error: {message}");
            return 2;
        }
    };
    match run(&args) {
        Ok(Some(out)) => {
            let options = pyjson::Options { indent: Some(1), ..pyjson::DEFAULT };
            println!("{}", pyjson::dumps(&out, options).unwrap_or_default());
            if out.get("accepted") == Some(&json!(false)) { 1 } else { 0 }
        }
        Ok(None) => 0,
        Err(Ok(message)) => {
            eprintln!("wingman: error: {message}");
            2
        }
        Err(Err(exc)) => {
            eprintln!("{}", exc.described());
            1
        }
    }
}

type Outcome = Result<Option<Value>, Result<String, Exception>>;

fn run(args: &Args) -> Outcome {
    let option = |name: &str| args.options.get(name).and_then(|v| v.first());
    let state = |args: &Args| choice(args.rest.first(), "state", &["on", "off"]).map_err(Ok);
    if args.command == "help" || args.command == "--help" {
        println!("usage: wingman [--port PORT] {{status,fit,retry,stop-everything,closemap,shot,start,stop,repair,restock,handover,resources,jump,switch,day,log,incidents,incident,ship}} ...");
        return Ok(None);
    }
    if args.command == "log" {
        let last = option("--last").map_or(Ok(50), |v| v.parse::<usize>().map_err(|_| Ok(format!("argument --last: invalid int value: '{v}'"))))?;
        let file = option("--file").map(PathBuf::from);
        println!("{}", log(last, option("--run").map(String::as_str), args.flags.contains("--why"), file.as_deref(), None).join("\n"));
        return Ok(None);
    }
    let w = Wingman::new(args.port);
    let out = match args.command.as_str() {
        "status" => w.status(),
        "fit" => w.post("/api/startup", &json!({"action": "fit_game_window"})),
        "retry" => w.post("/api/startup", &json!({"action": "retry_connection"})),
        "stop-everything" => w.post("/api/startup", &json!({"action": "stop_everything", "source": "cli"})),
        "closemap" => w.post("/api/startup", &json!({"action": "close_map"})),
        "shot" => {
            let path = args.rest.first().ok_or_else(|| Ok("the following arguments are required: path".to_string()))?;
            let crop = match args.options.get("--crop") {
                Some(v) if v.len() == 4 => {
                    let n: Result<Vec<i64>, _> = v.iter().map(|x| x.parse::<i64>()).collect();
                    let n = n.map_err(|_| Ok("argument --crop: invalid int value".to_string()))?;
                    Some([n[0], n[1], n[2], n[3]])
                }
                Some(_) => return Err(Ok("argument --crop: expected 4 arguments".into())),
                None => None,
            };
            w.shot(path, crop)
        }
        "resources" => {
            for name in &args.rest {
                choice(Some(name), "names", &RESOURCES).map_err(Ok)?;
            }
            w.resources(&args.rest)
        }
        "repair" => w.repair(state(args)?.as_deref()),
        "restock" => w.restock(state(args)?.as_deref()),
        "handover" => w.handover(state(args)?.as_deref()),
        "incidents" => {
            let incidents = w.incidents().map_err(Err)?;
            match option("--wait") {
                Some(seconds) => {
                    let seconds = seconds.parse::<f64>().map_err(|_| Ok(format!("argument --wait: invalid float value: '{seconds}'")))?;
                    let found = incidents.wait((seconds > 0.0).then_some(seconds), 2.0);
                    Ok(json!({"incident": found}))
                }
                None => Ok(json!({"incidents": incidents.list(10), "operator_attached": incidents.operator_attached()})),
            }
        }
        "incident" => {
            let action = choice(args.rest.first(), "action", &["claim", "resolve"]).map_err(Ok)?
                .ok_or_else(|| Ok("the following arguments are required: action".to_string()))?;
            let id = args.rest.get(1).ok_or_else(|| Ok("the following arguments are required: id".to_string()))?;
            let incidents = w.incidents().map_err(Err)?;
            let changed = if action == "claim" {
                incidents.claim(id)
            } else {
                let note = option("--note").ok_or_else(|| Ok("argument --note is required to resolve".to_string()))?;
                incidents.resolve(id, note)
            };
            Ok(changed.map_or_else(|why| json!({"accepted": false, "reason": why}), |incident| json!({"accepted": true, "incident": incident})))
        }
        "ship" => {
            choice(args.rest.first(), "action", &["stop"]).map_err(Ok)?
                .ok_or_else(|| Ok("the following arguments are required: action".to_string()))?;
            w.post("/api/startup", &json!({"action": "stop_movement"}))
        }
        "switch" => {
            let names: Vec<&str> = { let mut n: Vec<&str> = ACTIVITIES.iter().map(|(n, _)| *n).collect(); n.sort(); n };
            let activity = choice(args.rest.first(), "activity", &names).map_err(Ok)?
                .ok_or_else(|| Ok("the following arguments are required: activity".to_string()))?;
            w.switch(&activity).map(Value::Object)
        }
        "day" => match choice(args.rest.first(), "action", &["status"]).map_err(Ok)? {
            Some(_) => w.get("/api/activity"),
            None => w.post("/api/activity", &json!({"day": true})),
        },
        "jump" => {
            let sector = args.rest.first().ok_or_else(|| Ok("the following arguments are required: sector".to_string()))?;
            w.jump_for(sector, 900.0)
        }
        "stop" => {
            let routine = args.rest.first().ok_or_else(|| Ok("the following arguments are required: routine".to_string()))?;
            w.stop_routine(routine).map(|reply| {
                Value::Object(reply.as_object().into_iter().flatten().filter(|(k, _)| *k != "state").map(|(k, v)| (k.clone(), v.clone())).collect())
            })
        }
        _ => return start_command(&w, args),
    };
    out.map(Some).map_err(Err)
}

fn start_command(w: &Wingman, args: &Args) -> Outcome {
    let option = |name: &str| args.options.get(name).and_then(|v| v.first());
    let routine = args.rest.first().ok_or_else(|| Ok("the following arguments are required: routine".to_string()))?;
    let list = |name: &str, choices: &[&str]| -> Result<Option<Vec<String>>, Result<String, Exception>> {
        match args.options.get(name) {
            None => Ok(None),
            Some(values) => {
                for v in values {
                    choice(Some(v), name, choices).map_err(Ok)?;
                }
                Ok(Some(values.clone()))
            }
        }
    };
    let wait = option("--wait").map_or(Ok(0.0), |v| v.parse::<f64>().map_err(|_| Ok(format!("argument --wait: invalid float value: '{v}'"))))?;
    let start = Start {
        resources: list("--resources", &RESOURCES)?,
        targets: list("--targets", &["Platforms", "Drones"])?,
        prey: choice(option("--prey"), "--prey", &["yellow", "blue", "both"]).map_err(Ok)?,
        max_hp: option("--max-hp").map(|v| v.parse::<i64>().map_err(|_| Ok(format!("argument --max-hp: invalid int value: '{v}'"))))
            .transpose()?,
        survey: option("--survey").map(|v| v.parse::<i64>().map_err(|_| Ok(format!("argument --survey: invalid int value: '{v}'"))))
            .transpose()?,
        ship: choice(option("--ship"), "--ship", &crate::ship_change::SHIPS).map_err(Ok)?,
        sector: option("--sector").cloned(),
        spot: option("--spot").cloned(),
        steps: option("--steps").map(|t| json_argument(t)).transpose().map_err(Err)?,
        ops: option("--ops").map(|t| json_argument(t)).transpose().map_err(Err)?,
        in_place: args.flags.contains("--in-place"),
        stay: args.flags.contains("--stay-docked"),
        undock: args.flags.contains("--undock"),
    };
    let mut out = w.start(routine, &start).map_err(Err)?;
    let deadline = crate::clock::monotonic() + wait;
    while truthy(&get(&out, "accepted")) && crate::clock::monotonic() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        let status = w.status().map_err(Err)?;
        let r = or_empty(get(&get(&status, "routines"), routine));
        let state = get(&r, "state");
        // A routine is briefly "arming" (not yet active) before its first input.
        if !truthy(&get(&r, "active")) && !["arming", "active", "stopping"].iter().any(|s| state == json!(s)) {
            out = json!({"accepted": true, "finished": r});
            break;
        }
    }
    if out.get("state").is_some() {
        // The full dashboard state; the reason is enough here.
        out = json!({"accepted": get(&out, "accepted"), "reason": get(&out, "reason")});
    }
    Ok(Some(out))
}
