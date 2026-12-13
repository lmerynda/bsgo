//! Shared replay helpers for the parity tests.
#![allow(dead_code)]

use image::RgbImage;
use serde_json::{Map, Value, json};

pub fn base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// A recorded call's input frame: a fixture frame, a black frame with the read boxes'
/// crops pasted back, or a black frame of the recorded size.
pub fn frame_of(call: &Value, crops: &Map<String, Value>) -> RgbImage {
    if let Some(frame) = call.get("frame").and_then(Value::as_str) {
        return bsgo::fixtures::image(frame);
    }
    let size = &call["size"];
    let mut image = RgbImage::new(size[0].as_u64().unwrap() as u32, size[1].as_u64().unwrap() as u32);
    for key in call.get("crops").and_then(Value::as_array).into_iter().flatten() {
        let crop = &crops[key.as_str().unwrap()];
        let part = image::load_from_memory(&base64(crop[4].as_str().unwrap())).unwrap().to_rgb8();
        bsgo::pil::paste(&mut image, &part, crop[0].as_i64().unwrap(), crop[1].as_i64().unwrap());
    }
    image
}

/// A `(value, reason, confidence)` read as the JSON list Python's tuple becomes.
pub fn read3<T: serde::Serialize>(read: (Option<T>, Option<&str>, f64)) -> Value {
    json!([read.0, read.1, bsgo::pyjson::float(read.2)])
}

/// The recorded result leaves out wall-clock fields.
pub fn without_time(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.into_iter()
            .filter(|(k, _)| !matches!(k.as_str(), "utc" | "recognition_ms" | "frame_age_ms" | "captured_at"))
            .map(|(k, v)| (k, without_time(v))).collect()),
        Value::Array(items) => Value::Array(items.into_iter().map(without_time).collect()),
        other => other,
    }
}

/// A recorder.py image: a fixture frame, a fixture frame with a patched rectangle, or a PNG.
pub fn recorded_image(images: &Map<String, Value>, key: &str) -> RgbImage {
    let row = &images[key];
    if let Some(frame) = row.get("frame").and_then(Value::as_str) {
        let mut image = bsgo::fixtures::image(frame);
        if let Some(patch) = row.get("patch") {
            let part = image::load_from_memory(&base64(patch[4].as_str().unwrap())).unwrap().to_rgb8();
            bsgo::pil::paste(&mut image, &part, patch[0].as_i64().unwrap(), patch[1].as_i64().unwrap());
        }
        return image;
    }
    image::load_from_memory(&base64(row["png"].as_str().unwrap())).unwrap().to_rgb8()
}

/// Recorded images, the last one kept (calls on one frame come together; frames are large).
pub struct Images<'a> {
    pub images: &'a Map<String, Value>,
    last: Option<(String, std::rc::Rc<RgbImage>)>,
}

impl<'a> Images<'a> {
    pub fn new(images: &'a Map<String, Value>) -> Self {
        Images { images, last: None }
    }

    pub fn get(&mut self, key: &Value) -> std::rc::Rc<RgbImage> {
        let key = key.as_str().unwrap();
        if let Some((k, image)) = &self.last && k == key {
            return image.clone();
        }
        let image = std::rc::Rc::new(recorded_image(self.images, key));
        self.last = Some((key.to_string(), image.clone()));
        image
    }
}

/// Collect differences and fail once with the first few.
pub fn report(failures: &[String], total: usize) {
    assert!(failures.is_empty(), "{} of {} calls differ:\n{}", failures.len(), total,
        failures.iter().take(10).cloned().collect::<Vec<_>>().join("\n"));
}
