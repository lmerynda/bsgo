//! Bounded in-memory game view, independent of diagnostic archive budgets (`live_frame.py`).
//!
//! Deviations: `publish` takes a `NativeFrame` (Python ignored any other sample type,
//! so synthetic/replay images are never presented as native captures by construction);
//! sample identity (`sample is frame`) is `Arc::ptr_eq`; the JPEG bytes come from the
//! `image` crate's encoder at quality 85, so they decode to the same picture but are not
//! byte-identical to Pillow's. `observe` receives the observation's `FrameSource`: a native
//! frame and its diagnostic source share one pixel buffer, so `sample is frame` is
//! `Arc::ptr_eq` on that buffer.

use crate::diagnostics::{DiagnosticRun, FrameSource};
use crate::input::ValueError;
use crate::native_capture::NativeFrame;
use crate::state::Snapshot;
use crate::sync::Event;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveImageError {
    pub code: u16,
    pub reason: String,
}

fn image_error(code: u16, reason: &str) -> LiveImageError {
    LiveImageError { code, reason: reason.into() }
}

struct Inner {
    frame: Option<Arc<NativeFrame>>,
    version: u64,
    connected: bool,
    reason: Option<String>,
    observation_sequence: Option<u64>,
    observation_healthy: Option<bool>,
    encoded: Option<Arc<Vec<u8>>>,
}

/// Retain one immutable native sample and at most one encoded copy.
///
/// Acquisition publishes pixels without encoding or writing them to disk. HTTP
/// encoding takes place outside the sample lock, and only one encoder may run at a
/// time. Identity/version fencing never returns replacement pixels for an older request.
pub struct LiveFrameStore {
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
    pub maximum_age: f64,
    pub identity: String,
    inner: Mutex<Inner>,
    encoder: Mutex<()>,
}

impl Default for LiveFrameStore {
    fn default() -> Self {
        Self::new(Box::new(crate::clock::monotonic), 2.)
    }
}

impl LiveFrameStore {
    pub fn new(clock: Box<dyn Fn() -> f64 + Send + Sync>, maximum_age: f64) -> Self {
        LiveFrameStore {
            clock, maximum_age, identity: uuid::Uuid::new_v4().simple().to_string(),
            inner: Mutex::new(Inner { frame: None, version: 0, connected: true, reason: None,
                                      observation_sequence: None, observation_healthy: None, encoded: None }),
            encoder: Mutex::new(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn publish(&self, frame: &Arc<NativeFrame>) -> Result<(), ValueError> {
        if frame.rgb.len() > 64 * 1024 * 1024 {
            return Err(ValueError("live_frame_exceeds_pixel_budget".into()));
        }
        let mut inner = self.lock();
        inner.frame = Some(Arc::clone(frame));
        inner.version += 1;
        inner.encoded = None;
        inner.observation_sequence = None;
        inner.observation_healthy = None;
        Ok(())
    }

    pub fn observe(&self, snapshot: &Snapshot, sample: &FrameSource) {
        let mut inner = self.lock();
        if let Some(frame) = &inner.frame
            && let FrameSource::Native { rgb, .. } = sample
            && Arc::ptr_eq(&frame.rgb, rgb) && snapshot.acquisition_sequence == frame.acquisition_sequence
            && snapshot.session_epoch == frame.session_epoch {
            inner.observation_sequence = Some(snapshot.sequence);
            inner.observation_healthy = Some(snapshot.healthy);
        }
    }

    pub fn disconnect(&self, reason: &str) {
        let mut inner = self.lock();
        inner.connected = false;
        inner.reason = Some(reason.into());
    }

    pub fn snapshot(&self) -> Value {
        let (frame, version, connected, reason, sequence, healthy) = {
            let inner = self.lock();
            (inner.frame.clone(), inner.version, inner.connected, inner.reason.clone(),
             inner.observation_sequence, inner.observation_healthy)
        };
        let age = frame.as_ref().map(|f| (self.clock)() - f.acquired_at);
        let fresh = connected && age.is_some_and(|a| 0. <= a && a < self.maximum_age);
        let float = |v: Option<f64>| v.map_or(Value::Null, crate::pyjson::float);
        let reason = match reason.filter(|r| !r.is_empty()) {
            Some(reason) => Value::String(reason),
            None if fresh => Value::Null,
            None if frame.is_none() => json!("waiting_for_native_frame"),
            None => json!("capture_stale"),
        };
        let f = frame.as_deref();
        json!({
            "available": f.is_some(),
            "identity": f.map(|_| self.identity.clone()), "version": f.map(|_| version),
            "image_url": f.map(|_| format!("/api/live-image?identity={}&version={version}", self.identity)),
            "status": if fresh { "current" } else if f.is_some() { "last_known" } else { "waiting" },
            "fresh": fresh, "connected": connected, "reason": reason,
            "acquired_at": float(f.map(|f| f.acquired_at)), "age_seconds": float(age),
            "acquisition_sequence": f.map(|f| f.acquisition_sequence),
            "observation_sequence": sequence, "observation_healthy": healthy,
            "frame_size": f.map(|f| json!([f.width, f.height])),
            "geometry": f.map(|f| f.geometry.to_value()),
            "source_id": f.map(|f| f.source_id.clone()),
            "session_epoch": f.map(|f| f.session_epoch),
            "layout": f.map(|f| f.layout.clone()),
            "capture_started_at": float(f.and_then(|f| f.capture_started_at)),
            "capture_completed_at": float(f.and_then(|f| f.capture_completed_at)),
            "frame_produced_at": float(f.and_then(|f| f.frame_produced_at)),
        })
    }

    fn selected(&self, identity: &str, version: u64) -> Result<(Arc<NativeFrame>, Option<Arc<Vec<u8>>>), LiveImageError> {
        let inner = self.lock();
        let Some(frame) = &inner.frame else { return Err(image_error(404, "live_image_unavailable")) };
        if identity != self.identity || version != inner.version {
            return Err(image_error(409, "live_image_replaced"));
        }
        Ok((Arc::clone(frame), inner.encoded.clone()))
    }

    /// The JPEG of exactly the requested frame version, and its content type.
    pub fn image(&self, identity: &str, version: u64) -> Result<(Arc<Vec<u8>>, &'static str), LiveImageError> {
        let (_, encoded) = self.selected(identity, version)?;
        if let Some(encoded) = encoded {
            return Ok((encoded, "image/jpeg"));
        }
        let Ok(_encoding) = self.encoder.try_lock() else {
            return Err(image_error(503, "live_image_encoder_busy"));
        };
        let (frame, encoded) = self.selected(identity, version)?;
        if let Some(encoded) = encoded {
            return Ok((encoded, "image/jpeg"));
        }
        let mut buffer = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, 85)
            .encode(&frame.rgb, frame.width, frame.height, image::ExtendedColorType::Rgb8)
            .map_err(|_| image_error(500, "live_image_encoding_failed"))?;
        if buffer.len() > 16 * 1024 * 1024 {
            return Err(image_error(413, "live_image_exceeds_encoded_budget"));
        }
        let encoded = Arc::new(buffer);
        let mut inner = self.lock();
        if !inner.frame.as_ref().is_some_and(|f| Arc::ptr_eq(f, &frame)) || version != inner.version {
            return Err(image_error(409, "live_image_replaced"));
        }
        inner.encoded = Some(Arc::clone(&encoded));
        Ok((encoded, "image/jpeg"))
    }
}

/// The worker's observations go to the diagnostic run and mark the live frame they came from.
pub struct LiveFrameDiagnostics {
    pub diagnostic: Arc<DiagnosticRun>,
    pub frames: Arc<LiveFrameStore>,
}

impl crate::recognition::Observations for LiveFrameDiagnostics {
    fn observation(&self, snapshot: &Snapshot, events: Vec<Value>, source: &FrameSource, timings: &Value) -> bool {
        self.frames.observe(snapshot, source);
        self.diagnostic.observation(snapshot, events, source, timings)
    }
}

/// A failed sample source:Python's exception type name and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub type_name: String,
    pub message: String,
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SourceError {}

/// Paced samples for a recognition worker (`next_sample(stop_event)`); `Ok(None)` ends the stream.
pub trait SampleSource: Send {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Arc<NativeFrame>>, SourceError>;
    fn close(&mut self) {}
}

#[cfg(windows)]
impl SampleSource for crate::native_capture::NativeSource {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Arc<NativeFrame>>, SourceError> {
        crate::native_capture::NativeSource::next_sample(self, stop_event)
            .map_err(|e| SourceError { type_name: "NativeCaptureError".into(), message: e.0 })
    }

    fn close(&mut self) {
        crate::native_capture::NativeSource::close(self);
    }
}

/// Publishes every sample of `source` to the live view; a failed or ended stream disconnects it.
pub struct LiveFrameSource<S: SampleSource> {
    pub source: S,
    pub frames: Arc<LiveFrameStore>,
}

impl<S: SampleSource> SampleSource for LiveFrameSource<S> {
    fn next_sample(&mut self, stop_event: &Event) -> Result<Option<Arc<NativeFrame>>, SourceError> {
        let sample = match self.source.next_sample(stop_event) {
            Ok(sample) => sample,
            Err(error) => {
                self.frames.disconnect(&format!("source_failure: {}: {}", error.type_name, error.message));
                return Err(error);
            }
        };
        match &sample {
            Some(frame) => self.frames.publish(frame)
                .map_err(|e| SourceError { type_name: "ValueError".into(), message: e.0 })?,
            None => self.frames.disconnect("capture_stream_ended"),
        }
        Ok(sample)
    }

    fn close(&mut self) {
        self.source.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_capture::WindowGeometry;
    use indexmap::IndexMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn frame(sequence: u64, at: f64) -> Arc<NativeFrame> {
        let mut frame = NativeFrame::new(sequence, 3, "layout-x", at, 4, 2, vec![200u8; 24],
                                         WindowGeometry::new(17, 42, "game", (4, 2), (5, 6))).unwrap();
        frame.capture_started_at = Some(at - 0.25);
        Arc::new(frame)
    }

    fn store(now: Arc<AtomicU64>) -> LiveFrameStore {
        LiveFrameStore::new(Box::new(move || f64::from_bits(now.load(Ordering::SeqCst))), 2.)
    }

    #[test]
    fn snapshot_reports_waiting_current_stale_and_disconnected_frames() {
        let now = Arc::new(AtomicU64::new(10f64.to_bits()));
        let frames = store(Arc::clone(&now));
        assert_eq!(frames.identity.len(), 32);
        let waiting = frames.snapshot();
        assert_eq!((&waiting["status"], &waiting["reason"], &waiting["identity"]),
                   (&json!("waiting"), &json!("waiting_for_native_frame"), &Value::Null));
        let sample = frame(7, 9.5);
        frames.publish(&sample).unwrap();
        let mut fields = IndexMap::new();
        fields.insert("x".to_string(), crate::state::FieldValue::new(json!(1), 9.5).unwrap());
        let mut snapshot = Snapshot::new(11, 3, 7, 9.5, 9.6, "layout-x", (4, 2), fields);
        snapshot.healthy = false;
        frames.observe(&snapshot, &crate::recognition::Sample::diagnostic_source(&frame(7, 9.5)));
        assert_eq!(frames.snapshot()["observation_sequence"], Value::Null);
        frames.observe(&snapshot, &crate::recognition::Sample::diagnostic_source(&sample));
        let current = frames.snapshot();
        let text = crate::pyjson::dumps(&current, crate::pyjson::API).unwrap();
        assert_eq!(text, format!("{{\"available\": true, \"identity\": \"{id}\", \"version\": 1, \
            \"image_url\": \"/api/live-image?identity={id}&version=1\", \"status\": \"current\", \"fresh\": true, \
            \"connected\": true, \"reason\": null, \"acquired_at\": 9.5, \"age_seconds\": 0.5, \
            \"acquisition_sequence\": 7, \"observation_sequence\": 11, \"observation_healthy\": false, \
            \"frame_size\": [4, 2], \"geometry\": {{\"hwnd\": 17, \"pid\": 42, \"title\": \"game\", \
            \"client_size\": [4, 2], \"screen_origin\": [5, 6]}}, \"source_id\": \"native-visible-client\", \
            \"session_epoch\": 3, \"layout\": \"layout-x\", \"capture_started_at\": 9.25, \
            \"capture_completed_at\": null, \"frame_produced_at\": null}}", id = frames.identity));
        now.store(11.5f64.to_bits(), Ordering::SeqCst);
        let stale = frames.snapshot();
        assert_eq!((&stale["status"], &stale["reason"], &stale["fresh"]), (&json!("last_known"), &json!("capture_stale"), &json!(false)));
        frames.disconnect("capture_stream_ended");
        now.store(10f64.to_bits(), Ordering::SeqCst);
        let ended = frames.snapshot();
        assert_eq!((&ended["status"], &ended["reason"], &ended["connected"]),
                   (&json!("last_known"), &json!("capture_stream_ended"), &json!(false)));
    }

    #[test]
    fn image_is_fenced_by_identity_and_version_and_encoded_once() {
        let frames = LiveFrameStore::default();
        assert_eq!(frames.image(&frames.identity.clone(), 1).unwrap_err(), image_error(404, "live_image_unavailable"));
        frames.publish(&frame(1, 1.)).unwrap();
        let identity = frames.identity.clone();
        assert_eq!(frames.image("other", 1).unwrap_err(), image_error(409, "live_image_replaced"));
        assert_eq!(frames.image(&identity, 2).unwrap_err(), image_error(409, "live_image_replaced"));
        let (jpeg, kind) = frames.image(&identity, 1).unwrap();
        assert_eq!(kind, "image/jpeg");
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let decoded = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (4, 2));
        assert!(decoded.pixels().all(|p| p.0.iter().all(|c| c.abs_diff(200) <= 2)));
        assert!(Arc::ptr_eq(&jpeg, &frames.image(&identity, 1).unwrap().0));
        frames.publish(&frame(2, 1.)).unwrap();
        assert_eq!(frames.image(&identity, 1).unwrap_err(), image_error(409, "live_image_replaced"));
    }

    struct Scripted(Vec<Result<Option<Arc<NativeFrame>>, SourceError>>);

    impl SampleSource for Scripted {
        fn next_sample(&mut self, _stop: &Event) -> Result<Option<Arc<NativeFrame>>, SourceError> {
            self.0.remove(0)
        }
    }

    #[test]
    fn source_publishes_samples_and_disconnects_on_failure_or_end() {
        let frames = Arc::new(LiveFrameStore::default());
        let failure = SourceError { type_name: "NativeCaptureError".into(), message: "Window capture timed out".into() };
        let mut source = LiveFrameSource { source: Scripted(vec![Ok(Some(frame(1, 1.))), Err(failure.clone())]),
                                           frames: Arc::clone(&frames) };
        let stop = Event::new();
        assert!(source.next_sample(&stop).unwrap().is_some());
        assert_eq!(frames.snapshot()["version"], 1);
        assert_eq!(source.next_sample(&stop).unwrap_err(), failure);
        assert_eq!(frames.snapshot()["reason"], "source_failure: NativeCaptureError: Window capture timed out");
        let ended = Arc::new(LiveFrameStore::default());
        let mut source = LiveFrameSource { source: Scripted(vec![Ok(None)]), frames: Arc::clone(&ended) };
        assert!(source.next_sample(&stop).unwrap().is_none());
        assert_eq!(ended.snapshot()["reason"], "capture_stream_ended");
    }
}
