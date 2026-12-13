//! The stationary scan, throttle and approach probes on the scripted scenes of
//! parity/probes.py: each must end as the Python probe did (state, reason, the inputs
//! delivered in order, shutdown, evidence counts and result keys).

#[path = "support/fake_dispatcher.rs"]
mod fake_dispatcher;

use bsgo::diagnostics::FrameSource;
use bsgo::exception::Exception;
use bsgo::input::{ActionRecord, RecordingInputBackend};
use bsgo::recognition::{RecognitionResult, Recognizer, Sample, Source};
use bsgo::ship::{Dispatcher, DispatcherFactory};
use bsgo::state::FieldValue;
use bsgo::sync::Event;
use fake_dispatcher::FakeDispatcher;
use image::RgbImage;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const FRAME: (u32, u32) = (2560, 1440);

struct Pixel {
    sequence: u64,
    at: f64,
    values: Map<String, Value>,
}

impl Sample for Pixel {
    fn layout(&self) -> &str {
        "largehud-20261003"
    }
    fn acquired_at(&self) -> f64 {
        self.at
    }
    fn session_epoch(&self) -> u64 {
        1
    }
    fn acquisition_sequence(&self) -> u64 {
        self.sequence
    }
    fn window_id(&self) -> String {
        "42:17".into()
    }
    fn image(&self) -> Result<RgbImage, String> {
        Ok(RgbImage::from_pixel(4, 3, image::Rgb([(self.sequence % 256) as u8; 3])))
    }
    fn diagnostic_source(&self) -> FrameSource {
        FrameSource::Native { width: 4, height: 3, rgb: Arc::from(vec![(self.sequence % 256) as u8; 36]) }
    }
}

/// parity/probes.py's ship model.
struct Scene {
    distance: f64,
    hull: i64,
    identity: String,
    speeds: Map<String, Value>,
    steps: Map<String, Value>,
    throttle: String,
    events: Map<String, Value>,
    frame: u64,
    cancel: PathBuf,
    delivered: Vec<Value>,
}

impl Scene {
    fn new(spec: &Value, cancel: &Path) -> Scene {
        let merged = |defaults: Value, name: &str| {
            let mut map = defaults.as_object().unwrap().clone();
            if let Some(extra) = spec.get(name).and_then(Value::as_object) {
                map.extend(extra.clone());
            }
            map
        };
        Scene {
            distance: spec["distance"].as_f64().unwrap(), hull: spec.get("hull").and_then(Value::as_i64).unwrap_or(5005),
            identity: "asteroid:hp:3900".into(),
            speeds: merged(json!({"idle": 0, "full": 40, "notch": 5}), "speeds"),
            steps: merged(json!({"idle": 0, "full": 25, "notch": 5}), "steps"),
            throttle: spec.get("throttle").and_then(Value::as_str).unwrap_or("idle").into(),
            events: spec.get("events").and_then(Value::as_array).into_iter().flatten()
                .map(|row| (row["frame"].to_string(), row["set"].clone())).collect(),
            frame: 0, cancel: cancel.to_path_buf(), delivered: Vec::new(),
        }
    }

    fn on_delivery(&mut self, record: &ActionRecord, outcome: &str) {
        if outcome != "injected" {
            return;
        }
        let key = record.key.clone().map_or_else(|| json!(record.wheel_steps), Value::String);
        self.delivered.push(json!([record.kind, key]));
        match (record.kind.as_str(), record.key.as_deref()) {
            ("key_down", Some("PageUp")) => self.throttle = "full".into(),
            ("key_down", Some("PageDown")) => self.throttle = "idle".into(),
            ("mouse_wheel", _) => self.throttle = if record.wheel_steps.unwrap() > 0 { "notch" } else { "idle" }.into(),
            _ => {}
        }
    }

    fn values(&mut self) -> Map<String, Value> {
        self.frame += 1;
        if let Some(changes) = self.events.get(&self.frame.to_string()).cloned() {
            for (key, value) in changes.as_object().unwrap() {
                match key.as_str() {
                    "cancel" => std::fs::write(&self.cancel, "").unwrap(),
                    "hull" => self.hull = value.as_i64().unwrap(),
                    "identity" => self.identity = value.as_str().unwrap().into(),
                    other => panic!("unknown scene change {other}"),
                }
            }
        }
        self.distance -= self.steps[&self.throttle].as_f64().unwrap();
        let distance = if self.distance.fract() == 0.0 { json!(self.distance as i64) } else { json!(self.distance) };
        json!({"speed": self.speeds[&self.throttle], "distance": distance, "asteroid_selected": true,
               "target_identity": self.identity, "target_portrait": vec![3; 144], "target_max_hp": 3900,
               "hull_current": self.hull, "hull_max": 5005}).as_object().unwrap().clone()
    }
}

struct ScriptSource {
    scene: Arc<Mutex<Scene>>,
    interval: f64,
    sequence: u64,
}

impl Source for ScriptSource {
    type Item = Pixel;
    fn next_sample(&mut self, stop: &Event) -> Result<Option<Pixel>, String> {
        if stop.wait(Some(self.interval)) {
            return Ok(None);
        }
        self.sequence += 1;
        let at = bsgo::clock::monotonic();
        Ok(Some(Pixel { sequence: self.sequence, at, values: self.scene.lock().unwrap().values() }))
    }
}

fn recognize(sample: &Pixel) -> Result<RecognitionResult, String> {
    let fields: IndexMap<String, FieldValue> = sample.values.iter()
        .map(|(k, v)| (k.clone(), FieldValue::new(v.clone(), sample.at).unwrap())).collect();
    Ok(RecognitionResult { frame_size: FRAME, fields, healthy: true, reason: None })
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn outcome(result: &Map<String, Value>, scene: &Scene) -> Value {
    let counted = ["baseline", "scan_requests", "acceleration_requests", "brake_requests", "transition_requests",
                   "wheel_requests", "deliveries", "scan_deliveries"];
    let counts: Map<String, Value> = counted.iter().filter_map(|name| result.get(*name)
        .map(|v| (name.to_string(), json!(v.as_array().unwrap().len())))).collect();
    let mut keys: Vec<&String> = result.keys().collect();
    keys.sort();
    json!({"state": result["state"], "reason": result["reason"], "delivered": scene.delivered,
           "complete_diagnostics": result["complete_diagnostics"], "shutdown": result["shutdown"],
           "cancel_requested": result.get("cancel_requested"), "final_stop_observed": result.get("final_stop_observed"),
           "counts": counts, "keys": keys})
}

fn run(scenario: &Value, interval: f64) -> Value {
    let scratch = Scratch(std::env::temp_dir().join(format!("bsgo-probe-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let cancel = scratch.0.join("cancel");
    let scene = Arc::new(Mutex::new(Scene::new(&scenario["scene"], &cancel)));
    if scenario.get("cancel_before") == Some(&json!(true)) {
        std::fs::write(&cancel, "").unwrap();
    }
    let observed = scene.clone();
    let factory: DispatcherFactory = Arc::new(move |backend: Arc<RecordingInputBackend>, _journal| {
        let scene = observed.clone();
        backend.add_delivery_gate(Arc::new(|_record: &ActionRecord| true),
            Arc::new(move |record: &ActionRecord, outcome: &str| scene.lock().unwrap().on_delivery(record, outcome)));
        Ok(FakeDispatcher::new(backend) as Arc<dyn Dispatcher>)
    });
    let source_scene = scene.clone();
    let source = move || -> Result<ScriptSource, Exception> { Ok(ScriptSource { scene: source_scene, interval, sequence: 0 }) };
    let recognizer = || -> Result<Recognizer<Pixel>, Exception> { Ok(Box::new(recognize)) };
    let output = scratch.0.join("run");
    let configuration = json!({"scenario": scenario["name"]});
    let options = &scenario["options"];
    let result = match scenario["probe"].as_str().unwrap() {
        "scan" => {
            let mut o = bsgo::scan_probe::ScanProbeOptions::new(configuration, "largehud-20261003", "42:17", FRAME, true);
            o.scope = "synthetic".into();
            o.cancel_file = Some(cancel.clone());
            bsgo::scan_probe::run_scan_probe(&output, source, recognizer, &factory, o)
        }
        "throttle" => {
            let mut o = bsgo::throttle_probe::ThrottleProbeOptions::new(configuration, "largehud-20261003", "42:17", FRAME,
                                                                         (1280, 720), 1);
            (o.scope, o.baseline_seconds, o.stop_seconds, o.travel_budget) = ("synthetic".into(), 3.0, 5.0, 50.0);
            o.cancel_file = Some(cancel.clone());
            o.brake_at = options.get("brake_at").and_then(Value::as_f64);
            bsgo::throttle_probe::run_throttle_probe(&output, source, recognizer, &factory, o)
        }
        _ => {
            let mut o = bsgo::approach_probe::ApproachProbeOptions::new(configuration, "largehud-20261003", "42:17", FRAME);
            (o.scope, o.baseline_seconds, o.stop_seconds) = ("synthetic".into(), 3.0, 5.0);
            o.cancel_file = Some(cancel.clone());
            if options.get("two_regime") == Some(&json!(true)) {
                (o.brake_at, o.reduced_transition_at, o.sample_interval, o.decision_interval) = (800.0, Some(1300.0), 5.0, 5.0);
                (o.wheel_point, o.flight_point_assessed) = (Some((1280, 720)), true);
            } else {
                (o.brake_at, o.sample_interval, o.decision_interval) = (900.0, interval, interval);
                o.max_thrust_seconds = options.get("max_thrust_seconds").and_then(Value::as_f64);
            }
            bsgo::approach_probe::run_approach_probe(&output, source, recognizer, &factory, o)
        }
    }.unwrap_or_else(|e| panic!("{}: {}", scenario["name"], e.described()));
    let scene = scene.lock().unwrap();
    outcome(&result, &scene)
}

#[test]
fn probes_end_as_python_did_on_every_scripted_scene() {
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/probes.json")).unwrap()).unwrap();
    let interval = golden["interval"].as_f64().unwrap();
    let scenarios = golden["scenarios"].as_array().unwrap();
    let only = std::env::var("PROBE").ok();
    let handles: Vec<_> = scenarios.iter().filter(|s| only.as_deref().is_none_or(|o| s["name"] == o)).cloned()
        .map(|scenario| std::thread::spawn(move || (scenario["name"].clone(), scenario["python"].clone(), run(&scenario, interval))))
        .collect();
    let mut failures = Vec::new();
    for handle in handles {
        let (name, expected, actual) = handle.join().unwrap();
        if expected != actual {
            failures.push(format!("{name}:\n  python {expected}\n  rust   {actual}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
