//! `bsgo-dashboard wingman-mcp`: the Wingman CLI as an MCP server over stdio (JSON-RPC 2.0, one
//! message per line), for the `wingman` Claude Code agent alone (.claude/agents/wingman.md
//! connects it only while that agent runs).
//!
//! Every tool runs this same exe's `wingman ...` command, so the CLI stays the dashboard's one
//! client and its checks (ownership, guarded input) hold. What the server adds: the screenshot
//! comes back as a picture (scaled to 1920 wide, with the factor back to client pixels), a switch
//! runs in the background, and `wait` blocks until the run owning the game changes.

use crate::activities::ACTIVITIES;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Screenshots wider than this come back scaled down (a 4K frame is half size).
const SHOT_WIDTH: u32 = 1920;
const WAIT_LIMIT: f64 = 600.0;

struct Switch {
    activity: String,
    child: Child,
    output: PathBuf,
}

struct Server {
    exe: PathBuf,
    switch: Option<Switch>,
}

pub fn main() -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("wingman-mcp: cannot find its own exe: {error}");
            return 2;
        }
    };
    let mut server = Server { exe, switch: None };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                send(&mut out, json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": error.to_string()}}));
                continue;
            }
        };
        // Notifications have no id; replies from the client have no method.
        let (Some(id), Some(method)) = (message.get("id").cloned(), message.get("method").and_then(Value::as_str)) else { continue };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let reply = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "wingman", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Drives BSGO through the running Wingman dashboard. Look with status and screenshot, \
                                 act with switch/start/stop/input, follow runs with wait and log."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => Ok(server.call(params["name"].as_str().unwrap_or(""), params.get("arguments").unwrap_or(&json!({})))),
            _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
        };
        send(&mut out, match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        });
    }
    if let Some(switch) = server.switch.as_mut() {
        // The switch goes on without the server; the next status shows it.
        let _ = switch.child.try_wait();
    }
    0
}

fn send(out: &mut impl Write, message: Value) {
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

fn clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn text(ok: bool, body: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": body.into()}], "isError": !ok})
}

fn tools() -> Value {
    let mut activities: Vec<&str> = ACTIVITIES.iter().map(|(name, _)| *name).collect();
    activities.sort();
    json!([
        {
            "name": "status",
            "description": "Wingman's state: connection phase, game window (client_size, screen_origin), the routine owning \
                            game input (owner.owner, null when idle), mining resources, auto-repair/restock, every routine's state.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "screenshot",
            "description": "A picture of the game's client area now, with the local time. A full frame wider than 1920 px comes \
                            back scaled down: the text gives the factor to multiply image pixels by to get client pixels \
                            (2 at 4K), which input clicks use. crop [left, top, right, bottom] in client pixels returns that \
                            part at full detail (small text, quest numbers). save_as keeps the full-size PNG at that path.",
            "inputSchema": {"type": "object", "properties": {
                "crop": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4},
                "save_as": {"type": "string", "description": "absolute .png path"}
            }}
        },
        {
            "name": "log",
            "description": "Wingman's event log, newest last: decisions, states, run_ended lines with their cause, incidents. \
                            why: how the last run (or run) ended and the events leading up to it.",
            "inputSchema": {"type": "object", "properties": {
                "last": {"type": "integer", "default": 40},
                "run": {"type": "string", "description": "run id"},
                "why": {"type": "boolean"}
            }}
        },
        {
            "name": "switch",
            "description": "Start an activity the whole way, in the background: stop what runs, change ship if needed \
                            (docks), jump hop by hop, fly to the spot, start the routine. Takes minutes; follow it with wait.",
            "inputSchema": {"type": "object", "properties": {"activity": {"type": "string", "enum": activities}}, "required": ["activity"]}
        },
        {
            "name": "start",
            "description": "Start one routine (auto_mine, spectris_farm, gemino_farm, exrun_drones, hatir_farm, bonamist_farm, serpentos_farm, fly_to, \
                            ship_change, scan_field, ...; names under status.routines). options become CLI flags: \
                            {\"in_place\": true} is --in-place, {\"spot\": \"hatir_mining\"} is --spot hatir_mining, \
                            {\"ship\": \"Hel\"}, {\"resources\": [\"Tylium\"]}, {\"stay_docked\": true}, {\"undock\": true}, \
                            {\"wait\": 20} waits that many seconds for it to finish.",
            "inputSchema": {"type": "object", "properties": {
                "routine": {"type": "string"},
                "options": {"type": "object"}
            }, "required": ["routine"]}
        },
        {
            "name": "stop",
            "description": "Stop a running routine by name (the owner in status).",
            "inputSchema": {"type": "object", "properties": {"routine": {"type": "string"}}, "required": ["routine"]}
        },
        {
            "name": "wait",
            "description": "Block until the routine owning game input changes (a run ends or the next one of a switch starts), \
                            a background switch finishes, or seconds pass (max 600). Returns the owner change, the last \
                            run_ended line and the switch's result. Call again to keep following.",
            "inputSchema": {"type": "object", "properties": {"seconds": {"type": "number", "default": 120}}}
        },
        {
            "name": "input",
            "description": "Send clicks and keys through Wingman's guarded dispatcher (the ui_probe routine), only while no \
                            routine owns input. Coordinates are game client pixels (screenshot pixel x factor). Steps, in \
                            order: {\"click\": [x, y]} (add \"button\": \"right\"; a right-click on empty space turns the ship), \
                            {\"double\": [x, y]}, {\"hover\": [x, y]}, {\"key\": \"Escape\"}, {\"wait\": seconds}, \
                            {\"drag\": [x, y, to_x, to_y]}; each may carry a \"label\". Returns when the steps are done.",
            "inputSchema": {"type": "object", "properties": {
                "steps": {"type": "array", "items": {"type": "object"}},
                "wait": {"type": "number", "default": 60, "description": "seconds to wait for the steps to finish"}
            }, "required": ["steps"]}
        },
        {
            "name": "cli",
            "description": "Any other `wingman` command, as its arguments: [\"retry\"] reconnects after the game window moved, \
                            [\"fit\"], [\"closemap\"], [\"ship\", \"stop\"], [\"stop-everything\"], [\"resources\"] or \
                            [\"resources\", \"Tylium\", \"Titanium\"], [\"repair\", \"on\"], [\"restock\"], [\"jump\", \"hatir\"], \
                            [\"incidents\"], [\"incident\", \"resolve\", ID, \"--note\", TEXT], [\"day\", \"status\"].",
            "inputSchema": {"type": "object", "properties": {"args": {"type": "array", "items": {"type": "string"}}}, "required": ["args"]}
        }
    ])
}

/// A tool's options object as CLI flags: true → --name, arrays → --name a b, objects → --name JSON.
fn flags(options: &Map<String, Value>) -> Vec<String> {
    let mut args = Vec::new();
    for (key, value) in options {
        let flag = format!("--{}", key.replace('_', "-"));
        match value {
            Value::Bool(true) => args.push(flag),
            Value::Bool(false) | Value::Null => {}
            Value::Array(items) => {
                args.push(flag);
                args.extend(items.iter().map(plain));
            }
            Value::Object(_) => args.extend([flag, value.to_string()]),
            _ => args.extend([flag, plain(value)]),
        }
    }
    args
}

fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_string)
}

impl Server {
    fn command(&self, args: &[String]) -> Command {
        let mut command = Command::new(&self.exe);
        command.arg("wingman").args(args).stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    /// Runs `wingman <args>`: (exit 0, stdout then stderr).
    fn cli(&self, args: &[String]) -> (bool, String) {
        match self.command(args).output() {
            Ok(output) => {
                let mut body = String::from_utf8_lossy(&output.stdout).trim_end().to_string();
                let error = String::from_utf8_lossy(&output.stderr).trim_end().to_string();
                if !error.is_empty() {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body += &error;
                }
                (output.status.success(), body)
            }
            Err(error) => (false, format!("could not run {}: {error}", self.exe.display())),
        }
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Value {
        let string = |key: &str| arguments.get(key).and_then(Value::as_str).map(str::to_string);
        match name {
            "status" => {
                let (ok, body) = self.cli(&["status".into()]);
                text(ok, body)
            }
            "screenshot" => self.screenshot(arguments),
            "log" => {
                let mut args = vec!["log".to_string(), "--last".into(), arguments.get("last").and_then(Value::as_u64).unwrap_or(40).to_string()];
                if let Some(run) = string("run") {
                    args.extend(["--run".into(), run]);
                }
                if arguments.get("why").and_then(Value::as_bool) == Some(true) {
                    args.push("--why".into());
                }
                let (ok, body) = self.cli(&args);
                text(ok, body)
            }
            "start" => {
                let Some(routine) = string("routine") else { return text(false, "routine is required") };
                let mut args = vec!["start".to_string(), routine];
                if let Some(options) = arguments.get("options").and_then(Value::as_object) {
                    args.extend(flags(options));
                }
                let (ok, body) = self.cli(&args);
                text(ok, format!("{} {body}", clock()))
            }
            "stop" => {
                let Some(routine) = string("routine") else { return text(false, "routine is required") };
                let (ok, body) = self.cli(&["stop".into(), routine]);
                text(ok, format!("{} {body}", clock()))
            }
            "switch" => self.start_switch(string("activity")),
            "wait" => self.wait(arguments.get("seconds").and_then(Value::as_f64).unwrap_or(120.0)),
            "input" => {
                let Some(steps) = arguments.get("steps").filter(|s| s.is_array()) else { return text(false, "steps must be an array") };
                let wait = arguments.get("wait").and_then(Value::as_f64).unwrap_or(60.0);
                let args = ["start".to_string(), "ui_probe".into(), "--steps".into(), steps.to_string(), "--wait".into(), wait.to_string()];
                let (ok, body) = self.cli(&args);
                text(ok, format!("{} {body}", clock()))
            }
            "cli" => {
                let args: Vec<String> = arguments.get("args").and_then(Value::as_array).into_iter().flatten().map(plain).collect();
                if args.is_empty() {
                    return text(false, "args is required");
                }
                let (ok, body) = self.cli(&args);
                text(ok, body)
            }
            _ => text(false, format!("unknown tool: {name}")),
        }
    }

    fn screenshot(&self, arguments: &Value) -> Value {
        let path = std::env::temp_dir().join(format!("wingman-mcp-shot-{}.png", std::process::id()));
        let mut args = vec!["shot".to_string(), path.to_string_lossy().to_string()];
        let crop: Option<Vec<i64>> = arguments.get("crop").and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_i64).collect());
        if let Some(crop) = &crop {
            if crop.len() != 4 {
                return text(false, "crop is [left, top, right, bottom]");
            }
            args.push("--crop".into());
            args.extend(crop.iter().map(i64::to_string));
        }
        let taken = clock();
        let (ok, body) = self.cli(&args);
        if !ok {
            return text(false, body);
        }
        let image = match image::open(&path) {
            Ok(image) => image,
            Err(error) => return text(false, format!("{body}\ncould not read the shot: {error}")),
        };
        if let Some(save_as) = arguments.get("save_as").and_then(Value::as_str) {
            if let Err(error) = std::fs::copy(&path, save_as) {
                return text(false, format!("could not save to {save_as}: {error}"));
            }
        }
        let (width, height) = (image.width(), image.height());
        let scaled = if width > SHOT_WIDTH {
            image.resize_exact(SHOT_WIDTH, height * SHOT_WIDTH / width, image::imageops::FilterType::Triangle)
        } else {
            image
        };
        let factor = width as f64 / scaled.width() as f64;
        let mut jpeg = Vec::new();
        if let Err(error) = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85).encode_image(&scaled.to_rgb8()) {
            return text(false, format!("could not encode the shot: {error}"));
        }
        let (left, top) = crop.as_ref().map_or((0, 0), |c| (c[0], c[1]));
        let note = format!("{taken} game shot {width}x{height}, shown at {}x{}. Client pixel = ({left} + x * {factor:.3}, {top} + y * {factor:.3}).",
                           scaled.width(), scaled.height());
        json!({"content": [{"type": "image", "data": base64(&jpeg), "mimeType": "image/jpeg"}, {"type": "text", "text": note}], "isError": false})
    }

    fn start_switch(&mut self, activity: Option<String>) -> Value {
        let Some(activity) = activity else { return text(false, "activity is required") };
        if let Some(switch) = self.switch.as_mut() {
            if matches!(switch.child.try_wait(), Ok(None)) {
                return text(false, format!("a switch to {} is still running; wait for it, or stop its routine", switch.activity));
            }
        }
        let output = std::env::temp_dir().join(format!("wingman-mcp-switch-{}.txt", std::process::id()));
        let file = match std::fs::File::create(&output) {
            Ok(file) => file,
            Err(error) => return text(false, format!("could not create {}: {error}", output.display())),
        };
        let errors = match file.try_clone() {
            Ok(errors) => errors,
            Err(error) => return text(false, error.to_string()),
        };
        match self.command(&["switch".into(), activity.clone()]).stdout(file).stderr(errors).spawn() {
            Ok(child) => {
                self.switch = Some(Switch { activity: activity.clone(), child, output });
                text(true, format!("{} switch to {activity} started in the background; follow it with wait.", clock()))
            }
            Err(error) => text(false, format!("could not start the switch: {error}")),
        }
    }

    fn owner(&self) -> Option<String> {
        let (_, body) = self.cli(&["status".into()]);
        let status: Value = serde_json::from_str(&body).ok()?;
        status["owner"]["owner"].as_str().map(str::to_string)
    }

    fn wait(&mut self, seconds: f64) -> Value {
        let seconds = seconds.clamp(1.0, WAIT_LIMIT);
        let started = Instant::now();
        let before = self.owner();
        let switching = self.switch.as_mut().is_some_and(|s| matches!(s.child.try_wait(), Ok(None)));
        let mut after = before.clone();
        let mut why = "time is up";
        while started.elapsed().as_secs_f64() < seconds {
            std::thread::sleep(Duration::from_secs(3));
            after = self.owner();
            if after != before {
                why = "the owner changed";
                break;
            }
            if switching && self.switch.as_mut().is_some_and(|s| !matches!(s.child.try_wait(), Ok(None))) {
                why = "the switch finished";
                break;
            }
        }
        let name = |owner: &Option<String>| owner.clone().unwrap_or_else(|| "nobody".into());
        let mut lines = vec![format!("{} after {:.0} s, {why}: owner {} -> {}", clock(), started.elapsed().as_secs_f64(), name(&before), name(&after))];
        let (_, log) = self.cli(&["log".into(), "--last".into(), "80".into()]);
        if let Some(ended) = log.lines().filter(|l| l.contains("run_ended")).last() {
            lines.push(format!("last run_ended: {ended}"));
        }
        if let Some(switch) = self.switch.as_mut() {
            match switch.child.try_wait() {
                Ok(None) => lines.push(format!("switch to {} still running", switch.activity)),
                Ok(Some(code)) => {
                    let result = std::fs::read_to_string(&switch.output).unwrap_or_default();
                    let tail: Vec<&str> = result.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
                    lines.push(format!("switch to {} finished ({code}):\n{}", switch.activity, tail.join("\n")));
                    self.switch = None;
                }
                Err(error) => lines.push(format!("switch state unknown: {error}")),
            }
        }
        text(true, lines.join("\n"))
    }
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        encoded.push(TABLE[(n >> 18 & 63) as usize] as char);
        encoded.push(TABLE[(n >> 12 & 63) as usize] as char);
        encoded.push(if chunk.len() > 1 { TABLE[(n >> 6 & 63) as usize] as char } else { '=' });
        encoded.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    encoded
}
