//! test_mining_selection.py: the resources Auto-mine takes, one state the panel, the CLI and a
//! start request share, over the real dashboard server.

use bsgo::observer_ui::{ActionAdapter, Adapters, MiningSelection, ObservationAdapter, Py, UnattachedManualActions, make_server};
use bsgo::wingman::Wingman;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bsgo-mining-selection-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Auto-mine ready to start; start requests are recorded.
#[derive(Default)]
struct StartableActions {
    started: Mutex<Vec<(String, Value)>>,
}

impl StartableActions {
    fn snapshot() -> Value {
        let mut state = UnattachedManualActions::snapshot();
        let routine = &mut state["routines"]["auto_mine"];
        routine["available"] = json!(true);
        routine["ready"] = json!(true);
        state
    }
}

impl ObservationAdapter for StartableActions {}

impl ActionAdapter for StartableActions {
    fn actions_snapshot(&self) -> Py<Value> {
        Ok(Self::snapshot())
    }
    fn start_action(&self, name: &str, request: Value) -> Py<Value> {
        self.started.lock().unwrap().push((name.into(), request));
        Ok(json!({"accepted": true, "state": Self::snapshot()}))
    }
    fn stop_action(&self, _name: &str, _source: Option<&str>) -> Py<Value> {
        panic!("no stop in these tests")
    }
}

struct Served {
    port: u16,
    shutdown: bsgo::http::Shutdown,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Served {
    fn new(root: &Path, actions: Option<Arc<dyn ActionAdapter>>) -> Self {
        let actions = actions.unwrap_or_else(|| Arc::new(UnattachedManualActions));
        let server = make_server(root, 0, Adapters { action_adapter: Some(actions), ..Default::default() }).unwrap();
        let (port, shutdown) = (server.server_port(), server.shutdown_handle());
        Served { port, shutdown, thread: Some(std::thread::spawn(move || server.serve_forever())) }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn exchange(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let body = body.map(Value::to_string).unwrap_or_default();
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut text = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n", self.port);
        if method == "POST" {
            text.push_str(&format!("Content-Type: application/json\r\nOrigin: {}\r\nContent-Length: {}\r\n", self.url(), body.len()));
        }
        text.push_str("\r\n");
        text.push_str(&body);
        stream.write_all(text.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&raw[..split]).split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_slice(&raw[split + 4..]).unwrap())
    }

    fn get(&self, path: &str) -> Value {
        let (status, body) = self.exchange("GET", path, None);
        assert_eq!(status, 200, "{path}: {body}");
        body
    }

    fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.exchange("POST", path, Some(&body))
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn the_selection_is_set_shown_and_kept_across_restarts() {
    let scratch = Scratch::new();
    {
        let served = Served::new(&scratch.0, None);
        assert_eq!(served.get("/api/mining-resources"), json!({"resources": ["Tylium", "Water", "Titanium"]}));
        assert_eq!(served.post("/api/mining-resources", json!({"resources": ["Titanium", "Water"]})),
                   (200, json!({"accepted": true, "resources": ["Water", "Titanium"]})));
        assert_eq!(served.get("/api/manual-actions")["mining_resources"], json!(["Water", "Titanium"]));
        assert_eq!(served.post("/api/mining-resources", json!({"resources": []})).0, 400);
        assert_eq!(served.post("/api/mining-resources", json!({"resources": ["Gold"]})).0, 400);
        assert_eq!(served.post("/api/mining-resources", json!({"resources": ["Wässer"]})).0, 400);
    }
    let again = Served::new(&scratch.0, None);
    assert_eq!(again.get("/api/mining-resources"), json!({"resources": ["Water", "Titanium"]}), "kept across a restart");
    // A fresh process reads the file the selection was stored in.
    assert_eq!(MiningSelection::new(&scratch.0.join("mining-resources.json")).get(), ["Water", "Titanium"]);
}

#[test]
fn a_running_mine_sees_a_toggle_at_once_and_the_file_keeps_it() {
    // The user: "settings are for persistence, but we should have a working memory".
    let scratch = Scratch::new();
    let served = Served::new(&scratch.0, None);
    let run = MiningSelection::at(&scratch.0.join("manual-assist-1").join("..").join("mining-resources.json"));
    served.post("/api/mining-resources", json!({"resources": ["Tylium", "Water"]}));
    assert_eq!(run.get(), ["Tylium", "Water"], "the run's view is the panel's state");
    std::fs::write(scratch.0.join("mining-resources.json"), r#"["Titanium"]"#).unwrap();
    assert_eq!(run.get(), ["Tylium", "Water"], "read from memory, not the file");
    served.post("/api/mining-resources", json!({"resources": ["Water"]}));
    assert_eq!(MiningSelection::new(&scratch.0.join("mining-resources.json")).get(), ["Water"],
               "a fresh start loads what was last chosen");
}

#[test]
fn auto_repair_is_switched_on_at_every_start() {
    // The user: "let it always be on when we start the app".
    let scratch = Scratch::new();
    {
        let served = Served::new(&scratch.0, None);
        assert_eq!(served.post("/api/auto-repair", json!({"enabled": false})), (200, json!({"accepted": true, "enabled": false})));
        assert_eq!(served.get("/api/manual-actions")["auto_repair"], json!(false));
        assert_eq!(served.post("/api/auto-repair", json!({"enabled": "off"})).0, 400);
        assert_eq!(served.post("/api/auto-repair", json!({"enabled": 0})).0, 400);
    }
    let again = Served::new(&scratch.0, None);
    assert_eq!(again.get("/api/auto-repair"), json!({"enabled": true}), "on again after a restart");
}

#[test]
fn a_start_without_resources_takes_the_stored_ones_and_one_with_them_stores_them() {
    let scratch = Scratch::new();
    let actions = Arc::new(StartableActions::default());
    let served = Served::new(&scratch.0, Some(actions.clone()));
    served.post("/api/mining-resources", json!({"resources": ["Water", "Titanium"]}));
    served.post("/api/manual-actions", json!({"action": "start", "routine": "auto_mine", "request": {}}));
    assert_eq!(actions.started.lock().unwrap().last().unwrap().clone(),
               ("auto_mine".to_string(), json!({"resources": ["Water", "Titanium"]})));
    served.post("/api/manual-actions", json!({"action": "start", "routine": "auto_mine", "request": {"resources": ["Tylium"]}}));
    assert_eq!(actions.started.lock().unwrap().last().unwrap().clone(),
               ("auto_mine".to_string(), json!({"resources": ["Tylium"]})));
    assert_eq!(served.get("/api/mining-resources"), json!({"resources": ["Tylium"]}));
}

#[test]
fn the_cli_shows_and_sets_the_selection() {
    let scratch = Scratch::new();
    let served = Served::new(&scratch.0, None);
    let wingman = Wingman { base: served.url(), focuser: None };
    let chosen = vec!["Water".to_string(), "Titanium".to_string()];
    assert_eq!(wingman.resources(&chosen).unwrap()["resources"], json!(chosen));
    assert_eq!(wingman.resources(&[]).unwrap(), json!({"resources": ["Water", "Titanium"]}));
}
