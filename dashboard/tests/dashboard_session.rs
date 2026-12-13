//! test_dashboard_session.py: the dashboard's game session as it runs live. A stalled window
//! capture must not end it, nor stop the routine running in it. The game side (captures, the
//! routine's body) is faked.

use bsgo::event_log;
use bsgo::exception::Exception;
use bsgo::live_frame::{SampleSource, SourceError};
use bsgo::manual_assist::{ManualAssistController, RunArgs, Runner};
use bsgo::manual_assist_session::{SessionArgs, SessionSample, run_manual_assist_session};
use bsgo::native_capture::{NativeFrame, WindowGeometry};
use bsgo::recognition::RecognitionResult;
use bsgo::state::FieldValue;
use bsgo::sync::Event;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let path = std::env::temp_dir().join(format!("bsgo-session-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Window capture: a frame every 50 ms, except that the next `failures` captures raise the
/// way the live capture did ("timed out waiting for a fresh game frame").
#[derive(Default)]
struct Capture {
    builds: AtomicUsize,
    failures: AtomicU64,
    sequence: AtomicU64,
}

struct CaptureSource(Arc<Capture>);

impl SampleSource for CaptureSource {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<SessionSample>, SourceError> {
        if stop_event.wait(Some(0.05)) {
            return Ok(None);
        }
        let capture = &self.0;
        if capture.failures.load(Ordering::SeqCst) > 0 {
            capture.failures.fetch_sub(1, Ordering::SeqCst);
            return Err(SourceError { type_name: "RuntimeError".into(),
                message: "NativeCaptureError: Window capture timed out waiting for a fresh game frame".into() });
        }
        let sequence = capture.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let frame = NativeFrame::new(sequence, 1, "test", bsgo::clock::monotonic(), 4, 3, vec![0u8; 36],
                                     WindowGeometry::new(17, 42, "fixture", (4, 3), (0, 0))).unwrap();
        Ok(Some(Arc::new(frame)))
    }
}

fn recognizer(sample: &SessionSample) -> Result<RecognitionResult, String> {
    let mut fields = indexmap::IndexMap::new();
    fields.insert("hull_current".to_string(), FieldValue::new(json!(5005), sample.acquired_at).unwrap());
    fields.insert("hull_max".to_string(), FieldValue::new(json!(5005), sample.acquired_at).unwrap());
    Ok(RecognitionResult { frame_size: (4, 3), fields, healthy: true, reason: None })
}

fn drained() -> Value {
    json!({"input_idle": true, "dispatcher": true, "recognition": true, "source": true})
}

/// A farm run that goes on until its stop request.
#[derive(Default)]
struct Farm {
    started: Event,
    stopped_by: Mutex<Option<String>>,
}

impl Runner for Farm {
    fn run(&self, _name: &str, args: RunArgs) -> Result<Value, Exception> {
        let backend = bsgo::input::RecordingInputBackend::new(bsgo::input::BackendOptions::default()).unwrap();
        let (down, _) = backend.press_key("Z", &bsgo::input::Context::default()).unwrap();
        (args.on_delivery)(&down, "injected");
        self.started.set();
        while !args.cancel_file.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        *self.stopped_by.lock().unwrap() = Some(std::fs::read_to_string(&args.cancel_file).unwrap());
        Ok(json!({"state": "recorded", "reason": "stopped", "shutdown": drained()}))
    }

    fn supports(&self, name: &str) -> bool {
        name == "spectris_farm"
    }
}

type Until = Box<dyn FnOnce(&Mutex<Vec<Arc<ManualAssistController>>>, &Event) + Send>;

fn session(directory: &Path, capture: &Arc<Capture>, farm: &Arc<Farm>, grace: f64, until: Until) -> Value {
    let cancel = directory.join("session-stop.request");
    let controllers: Arc<Mutex<Vec<Arc<ManualAssistController>>>> = Arc::default();
    let ended = Arc::new(Event::new());
    let stopper = {
        let (controllers, ended, cancel) = (controllers.clone(), ended.clone(), cancel.clone());
        std::thread::spawn(move || {
            until(&controllers, &ended);
            if !ended.is_set() {
                std::fs::write(&cancel, "explicit dashboard shutdown").unwrap();
            }
        })
    };
    let factory = {
        let capture = capture.clone();
        Arc::new(move || {
            capture.builds.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(CaptureSource(capture.clone())) as Box<dyn SampleSource>)
        })
    };
    let mut args = SessionArgs::new(factory, Box::new(|| Ok(Box::new(recognizer))), json!({}));
    let farm_runner = farm.clone();
    args.runner = Some(Box::new(move |_| farm_runner as Arc<dyn Runner>));
    args.cancel_file = Some(cancel);
    args.on_ready = Some(Arc::new(move |controller, _, _| controllers.lock().unwrap().push(controller)));
    args.synthetic = true;
    args.shutdown_timeout = 5.;
    args.capture_grace = grace;
    let report = run_manual_assist_session(&directory.join("session"), args).unwrap();
    ended.set();
    stopper.join().unwrap();
    report
}

#[test]
fn a_stalled_capture_is_rebuilt_and_the_running_farm_goes_on() {
    // Live 2026-11-24 02:49: one 4 s capture stall ended the session, its closing stopped the
    // Bonamist farm, and every start then read controller_closed.
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Scratch::new();
    let events = scratch.0.join("events.jsonl");
    event_log::start(&events);
    let (capture, farm) = (Arc::new(Capture::default()), Arc::new(Farm::default()));
    let seen: Arc<Mutex<Value>> = Arc::default();
    let until: Until = {
        let (capture, farm, seen) = (capture.clone(), farm.clone(), seen.clone());
        Box::new(move |controllers, _ended| {
            let controller = loop {
                if let Some(controller) = controllers.lock().unwrap().first() {
                    break controller.clone();
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            controller.start_action("spectris_farm", Some(&json!({"targets": ["Drones"]}))).unwrap();
            assert!(farm.started.wait(Some(3.)));
            capture.failures.store(3, Ordering::SeqCst); // about 3 s of nothing, as live
            let sequence = capture.sequence.load(Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(8);
            while capture.sequence.load(Ordering::SeqCst) < sequence + 3 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let state = controller.actions_snapshot();
            *seen.lock().unwrap() = json!({"owner": state["ownership"]["owner"],
                                           "reason": state["routines"]["spectris_farm"]["reason"]});
        })
    };
    let report = session(&scratch.0, &capture, &farm, 30., until);
    event_log::stop();
    assert_eq!(*seen.lock().unwrap(), json!({"owner": "spectris_farm", "reason": "already_active"}));
    assert_eq!(report["result"]["reason"], "session_cancel_requested");
    assert_eq!(farm.stopped_by.lock().unwrap().as_deref(),
               Some("auto stop: dashboard closing: session ended: session_cancel_requested"));
    let kinds: Vec<String> = event_log::read(&events).iter().map(|row| row["kind"].as_str().unwrap().to_string()).collect();
    let index = |kind: &str| kinds.iter().position(|k| k == kind).unwrap_or_else(|| panic!("no {kind} in {kinds:?}"));
    assert!(index("capture_stalled") < index("capture_recovered"));
    assert!(index("capture_recovered") < index("session_cancel_requested"));
    assert!(index("session_cancel_requested") < index("controller_closed"));
}

#[test]
fn a_capture_that_never_comes_back_still_ends_the_session() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Scratch::new();
    let capture = Arc::new(Capture::default());
    capture.failures.store(1_000_000, Ordering::SeqCst);
    let report = session(&scratch.0, &capture, &Arc::new(Farm::default()), 0.5,
                         Box::new(|_, ended| { ended.wait(Some(10.)); }));
    let reason = report["result"]["reason"].as_str().unwrap();
    assert!(reason.contains("Window capture timed out"), "{reason}");
    assert!(capture.builds.load(Ordering::SeqCst) > 1);
}
