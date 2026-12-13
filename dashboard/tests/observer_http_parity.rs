//! The dashboard server answers every route and refusal path byte for byte as the Python
//! server did (golden from dashboard/parity/observer_http.py). Both sides drop the Server and
//! Date lines, put placeholders on run-to-run values (clocks, uuids, the runs root, status
//! ages) and recompute Content-Length from that normalised body; the raw Content-Length is
//! checked against the raw body here.

use bsgo::exception::Exception;
use bsgo::fixtures::golden;
use bsgo::live_frame::LiveImageError;
use bsgo::observer_ui::{ActionAdapter, Adapters, DockAdapter, ImageFailure, ModeController, ObservationAdapter, Py,
                        StartupAdapter, TailnetAccess, make_server, resolve};
use bsgo::pyjson;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// An adapter whose methods are exactly the script's keys (the Python script's `fake`).
struct Fake {
    script: Mutex<Map<String, Value>>,
}

impl Fake {
    fn spec(&self, name: &str) -> Option<Value> {
        self.script.lock().unwrap().get(name).cloned()
    }

    fn call(&self, name: &str, args: Vec<Value>) -> Option<Py<Value>> {
        let spec = self.spec(name)?;
        if let Some(kind) = spec.get("raise") {
            return Some(Err(Exception::new(kind.as_str().unwrap(), "fake")));
        }
        let mut value = spec["return"].clone();
        if spec.get("echo") == Some(&json!(true)) {
            value["echo"] = Value::Array(args);
        }
        Some(Ok(value))
    }

    /// A method every adapter of this role has in Python; missing is `AttributeError`.
    fn required(&self, name: &str, args: Vec<Value>) -> Py<Value> {
        self.call(name, args).unwrap_or_else(|| Err(Exception::new("AttributeError", name)))
    }
}

impl ObservationAdapter for Fake {
    fn game_state_snapshot(&self) -> Option<Py<Value>> {
        self.call("game_state_snapshot", vec![])
    }
}

impl ActionAdapter for Fake {
    fn actions_snapshot(&self) -> Py<Value> {
        self.required("actions_snapshot", vec![])
    }

    fn start_action(&self, name: &str, request: Value) -> Py<Value> {
        self.required("start_action", vec![json!(name), request])
    }

    fn stop_action(&self, name: &str, source: Option<&str>) -> Py<Value> {
        self.required("stop_action", vec![json!(name), json!(source)])
    }

    fn has_stop_everything(&self) -> bool {
        self.spec("stop_everything").is_some()
    }

    fn stop_everything(&self, source: &str) -> Option<Py<Value>> {
        self.call("stop_everything", vec![json!(source)])
    }

    fn focus_handover_snapshot(&self) -> Option<Py<Value>> {
        self.call("focus_handover_snapshot", vec![])
    }

    fn set_focus_handover(&self, enabled: &Value) -> Option<Py<Value>> {
        self.call("set_focus_handover", vec![enabled.clone()])
    }

    fn live_frame_snapshot(&self) -> Option<Py<Value>> {
        self.call("live_frame_snapshot", vec![])
    }

    fn live_frame_image(&self, _identity: &str, _version: u64) -> Option<Result<(Vec<u8>, String), ImageFailure>> {
        let spec = self.spec("live_frame_image")?;
        Some(match spec.get("raise").and_then(Value::as_str) {
            Some("LiveImageError") => Err(ImageFailure::Live(LiveImageError {
                code: spec["code"].as_u64().unwrap() as u16, reason: spec["reason"].as_str().unwrap().into() })),
            Some(kind) => Err(ImageFailure::Other(Exception::new(kind, "fake"))),
            None => Ok((latin1(spec["data"].as_str().unwrap()), spec["mime"].as_str().unwrap().into())),
        })
    }

    fn close_map(&self) -> Option<Py<Value>> {
        self.call("close_map", vec![])
    }

    fn stop_movement(&self) -> Option<Py<Value>> {
        self.call("stop_movement", vec![])
    }
}

impl StartupAdapter for Fake {
    fn startup_snapshot(&self) -> Py<Value> {
        self.required("startup_snapshot", vec![])
    }

    fn retry_connection(&self) -> Py<Value> {
        self.required("retry_connection", vec![])
    }

    fn set_focus_handover(&self, enabled: &Value) -> Py<Value> {
        self.required("set_focus_handover", vec![enabled.clone()])
    }

    fn today_snapshot(&self) -> Option<Py<Value>> {
        self.call("today_snapshot", vec![])
    }

    fn features_snapshot(&self) -> Option<Py<Value>> {
        self.call("features_snapshot", vec![])
    }

    fn set_feature(&self, feature: &str, enabled: bool) -> Option<Py<Value>> {
        self.call("set_feature", vec![json!(feature), json!(enabled)])
    }

    fn fit_game_window(&self) -> Option<Py<Value>> {
        self.call("fit_game_window", vec![])
    }
}

impl ModeController for Fake {
    fn snapshot(&self) -> Py<Value> {
        self.required("snapshot", vec![])
    }

    fn request(&self, mode: &str) -> Py<Value> {
        self.required("request", vec![json!(mode)])
    }
}

impl DockAdapter for Fake {
    fn dock_snapshot(&self) -> Option<Py<Value>> {
        self.call("dock_snapshot", vec![])
    }

    fn claim_hotkey(&self, sequence: &Value) -> Option<Py<Value>> {
        self.call("claim_hotkey", vec![sequence.clone()])
    }
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c as u32).expect("latin-1 text")).collect()
}

fn build(root: &Path, tree: &Value) {
    for folder in tree["dirs"].as_array().unwrap() {
        std::fs::create_dir_all(root.join(folder.as_str().unwrap())).unwrap();
    }
    for row in tree["files"].as_array().unwrap() {
        let path = root.join(row[0].as_str().unwrap());
        std::fs::write(&path, row[1].as_str().unwrap().as_bytes()).unwrap();
        if let Some(stamp) = row[2].as_u64() {
            let at = UNIX_EPOCH + Duration::from_nanos(stamp);
            File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        }
    }
}

/// `json.dumps(text)[1:-1]` in both spellings.
fn json_spellings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for options in [pyjson::DEFAULT, pyjson::API] {
        let quoted = pyjson::dumps(&json!(text), options).unwrap();
        let inner = quoted[1..quoted.len() - 1].to_string();
        if !out.contains(&inner) {
            out.push(inner);
        }
    }
    out
}

fn materialise(value: &Value, root: &Path) -> Value {
    let alpha = &json_spellings(&root.join("alpha").to_string_lossy())[0];
    let text = pyjson::dumps(value, pyjson::DEFAULT).unwrap().replace("<RUN alpha>", alpha);
    serde_json::from_str(&text).unwrap()
}

/// `re.sub(r'"key": (-?[0-9][0-9.eE+-]*|"(?:[^"\\]|\\.)*"|null)', ...)`, nulls kept.
fn replace_value(text: &str, key: &str) -> String {
    let needle = format!("\"{key}\": ");
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let value = &rest[at + needle.len()..];
        let bytes = value.as_bytes();
        let end = if value.starts_with("null") {
            None
        } else if bytes.first() == Some(&b'"') {
            let mut i = 1;
            loop {
                match bytes.get(i) {
                    Some(b'"') => break Some(i + 1),
                    Some(b'\\') if i + 1 < bytes.len() => i += 2,
                    Some(b'\\') | None => break None,
                    Some(_) => i += 1,
                }
            }
        } else {
            let start = usize::from(bytes.first() == Some(&b'-'));
            if bytes.get(start).is_some_and(u8::is_ascii_digit) {
                let mut i = start + 1;
                while bytes.get(i).is_some_and(|b| b.is_ascii_digit() || b".eE+-".contains(b)) {
                    i += 1;
                }
                Some(i)
            } else {
                None
            }
        };
        match end {
            Some(end) => {
                out.push_str(&rest[..at]);
                out.push_str(&format!("\"{key}\": \"<{key}>\""));
                rest = &value[end..];
            }
            None => {
                let step = at + rest[at..].chars().next().unwrap().len_utf8();
                out.push_str(&rest[..step]);
                rest = &rest[step..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The normalised response and its whole body text (shown when a hashed body differs).
fn normalise(raw: &[u8], root: &Path, golden: &Value, head_request: bool) -> (Value, String) {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n");
    let (head, body) = match split {
        Some(at) => (&raw[..at], &raw[at + 4..]),
        None => (raw, &raw[raw.len()..]),
    };
    let head: String = head.iter().map(|&b| b as char).collect();
    let lines: Vec<&str> = head.split("\r\n").filter(|l| !l.starts_with("Server: ") && !l.starts_with("Date: ")).collect();
    if let Some(length) = lines.iter().find_map(|l| l.strip_prefix("Content-Length: ")) {
        let sent = if head_request { 0 } else { length.parse::<usize>().unwrap() };
        assert_eq!(sent, body.len(), "Content-Length of {head:?}");
    }
    let data: Vec<u8> = if lines.iter().any(|l| l.starts_with("Content-Type: application/json")) {
        let mut text = String::from_utf8(body.to_vec()).unwrap();
        for spelling in json_spellings(&root.to_string_lossy()) {
            text = text.replace(&spelling, "<ROOT>");
        }
        for key in golden["volatile"].as_array().unwrap() {
            text = replace_value(&text, key.as_str().unwrap());
        }
        text.into_bytes()
    } else {
        body.to_vec()
    };
    let lines: Vec<String> = lines.iter().map(|l| if l.starts_with("Content-Length: ") {
        format!("Content-Length: {}", data.len())
    } else {
        l.to_string()
    }).collect();
    let body = if data.len() > golden["body_limit"].as_u64().unwrap() as usize {
        json!({"sha256": format!("{:x}", Sha256::digest(&data)), "length": data.len()})
    } else {
        json!(data.iter().map(|&b| b as char).collect::<String>())
    };
    (json!({"head": lines.join("\r\n"), "body": body}), String::from_utf8_lossy(&data).into_owned())
}

fn exchange(port: u16, request: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(&latin1(&request.replace("{port}", &port.to_string()))).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    raw
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bsgo-observer-http-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn replay(name: &str) {
    let golden = golden("observer_http.json");
    let config = &golden["configs"][name];
    let base = scratch(name);
    build(&base, &golden["tree"]);
    let root = resolve(&base);
    let fake = Arc::new(Fake { script: Mutex::new(materialise(&config["script"], &root).as_object().unwrap().clone()) });
    let roles = &config["roles"];
    let role = |name: &str| roles.get(name) == Some(&json!(true));
    let adapters = Adapters {
        action_adapter: role("actions").then(|| fake.clone() as Arc<dyn ActionAdapter>),
        startup_adapter: role("startup").then(|| fake.clone() as Arc<dyn StartupAdapter>),
        mode_controller: role("mode").then(|| fake.clone() as Arc<dyn ModeController>),
        dock_adapter: role("dock").then(|| fake.clone() as Arc<dyn DockAdapter>),
        observation_adapter: role("observations").then(|| fake.clone() as Arc<dyn ObservationAdapter>),
        tailnet: config["tailnet"].as_array().map(|t| TailnetAccess::new(t[0].as_str().unwrap(), t[1].as_str().unwrap()).unwrap()),
    };
    let server = make_server(&root, 0, adapters).unwrap();
    let port = server.server_port();
    std::thread::spawn(move || server.serve_forever());
    let mut checked = 0;
    for step in config["steps"].as_array().unwrap() {
        if let Some(set) = step.get("set") {
            let mut script = fake.script.lock().unwrap();
            for (key, value) in materialise(set, &root).as_object().unwrap() {
                assert!(script.contains_key(key), "{key}");
                script.insert(key.clone(), value.clone());
            }
            continue;
        }
        if let Some(drop) = step.get("drop") {
            let mut script = fake.script.lock().unwrap();
            for key in drop.as_array().unwrap() {
                script.shift_remove(key.as_str().unwrap());
            }
            continue;
        }
        let request = step["request"].as_str().unwrap();
        if step.get("needs") == Some(&json!("activities")) {
            // activities.rs is not in the crate yet (rs/w3-fights); these steps join after its merge.
            assert!(request.contains(" /api/activity "), "{request:?}");
            continue;
        }
        let (response, text) = normalise(&exchange(port, request), &root, &golden, request.starts_with("HEAD "));
        assert_eq!(response, step["response"], "{name}: {request:?}\nbody: {text}");
        checked += 1;
    }
    assert!(checked > 0);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn unattached_server_matches_python() {
    replay("unattached");
}

#[test]
fn attached_adapters_match_python() {
    replay("attached");
}

#[test]
fn raising_adapters_match_python() {
    replay("raising");
}

#[test]
fn pinned_session_matches_python() {
    replay("pinned");
}

#[test]
fn tailnet_origin_matches_python() {
    replay("tailnet");
}

#[test]
fn attached_mode_controller_matches_python() {
    replay("controller-mode");
}
