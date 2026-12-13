//! Nonblocking telemetry journal with rotating files and verified ZIP packages (`trace.py`).
//!
//! Completed packages become verified ZIP archives; the active package keeps raw JSONL
//! segments. Logging failures remain visible and never control input.
//!
//! Deviations: Rust's std already reaches long Windows paths, so `_io_path` is not ported;
//! `iter_trace_events` returns the events instead of yielding them; error texts keep
//! Python's `<Type>: <message>` shape with Rust's I/O messages ("OSError: ..."); the run
//! id is 32 random hex digits in uuid4 layout drawn from std's OS-seeded hasher keys.

use crate::clock;
use crate::execution::Journal;
use crate::pyjson::{self, Options};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MANIFEST: Options = Options { ensure_ascii: true, allow_nan: false, indent: Some(2) };

/// 32 lowercase hex digits shaped like `uuid.uuid4().hex`.
pub fn random_hex_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let (a, b) = (std::collections::hash_map::RandomState::new(), std::collections::hash_map::RandomState::new());
    let draw = |state: &std::collections::hash_map::RandomState, salt: u128| {
        let mut hasher = state.build_hasher();
        hasher.write_u128(salt ^ std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        hasher.finish()
    };
    let mut value = ((draw(&a, 1) as u128) << 64) | draw(&b, 2) as u128;
    value = (value & !(0xf << 76)) | (0x4 << 76);
    value = (value & !(0x3 << 62)) | (0x2 << 62);
    format!("{value:032x}")
}

fn os_error(error: impl std::fmt::Display) -> String {
    format!("OSError: {error}")
}

#[derive(Default)]
struct State {
    queue: VecDeque<Vec<u8>>,
    submitted: u64,
    accepted: u64,
    written: u64,
    dropped: u64,
    closing: bool,
    finished: bool,
    error: Option<String>,
    segments: VecDeque<String>,
    segment_count: u64,
    first_segment: Option<String>,
    archives: VecDeque<String>,
    archive_count: u64,
    archived_events: u64,
    active_package_events: u64,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    done: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Clone)]
struct Config {
    directory: PathBuf,
    run_id: String,
    queue_capacity: usize,
    package_capacity: u64,
    max_file_bytes: u64,
}

pub struct TraceJournal {
    pub directory: PathBuf,
    pub run_id: String,
    pub queue_capacity: usize,
    pub package_capacity: u64,
    pub max_file_bytes: u64,
    pub max_event_bytes: usize,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl TraceJournal {
    /// Python's defaults: 64 000 queued events, 64 000-event packages, 8 MiB files, 64 KiB events.
    pub fn with_defaults(directory: &Path) -> Result<Self, String> {
        Self::new(directory, 64000, 64000, 8 * 1024 * 1024, 64 * 1024)
    }

    pub fn new(directory: &Path, queue_capacity: usize, package_capacity: u64, max_file_bytes: u64,
               max_event_bytes: usize) -> Result<Self, String> {
        for (name, value) in [("queue_capacity", queue_capacity as u64), ("max_file_bytes", max_file_bytes),
                              ("max_event_bytes", max_event_bytes as u64), ("package_capacity", package_capacity)] {
            if value == 0 {
                return Err(format!("{name} must be a positive integer"));
            }
        }
        fs::create_dir_all(directory).map_err(os_error)?;
        let directory = resolved(directory).map_err(os_error)?;
        let config = Config { directory: directory.clone(), run_id: random_hex_id(), queue_capacity, package_capacity, max_file_bytes };
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), wake: Condvar::new(), done: Condvar::new() });
        let thread = {
            let (shared, config) = (shared.clone(), config.clone());
            std::thread::Builder::new().name("bsgo-trace-writer".into()).spawn(move || run(&shared, &config)).map_err(os_error)?
        };
        Ok(TraceJournal { directory, run_id: config.run_id, queue_capacity, package_capacity, max_file_bytes, max_event_bytes,
                          shared, thread: Mutex::new(Some(thread)) })
    }

    /// Copy an event into a bounded queue; no filesystem calls occur here.
    pub fn submit(&self, event: &Value) -> bool {
        let payload = event.as_object().and_then(|_| pyjson::dumps_compact(event, false, false).ok())
            .filter(|p| p.len() <= self.max_event_bytes);
        let mut state = self.shared.lock();
        state.submitted += 1;
        let Some(payload) = payload else {
            state.dropped += 1;
            return false;
        };
        if state.closing || state.error.is_some() || state.queue.len() >= self.queue_capacity {
            state.dropped += 1;
            return false;
        }
        let line = format!("{{\"journal_sequence\":{},\"recorded_at\":{},\"payload\":{payload}}}\n", state.submitted,
                           pyjson::float_repr(clock::monotonic()));
        state.queue.push_back(line.into_bytes());
        state.accepted += 1;
        self.shared.wake.notify_one();
        true
    }

    pub fn stats(&self) -> Value {
        stats(&self.shared.lock(), &self.config())
    }

    fn config(&self) -> Config {
        Config { directory: self.directory.clone(), run_id: self.run_id.clone(), queue_capacity: self.queue_capacity,
                 package_capacity: self.package_capacity, max_file_bytes: self.max_file_bytes }
    }

    /// Finish accepted events and join the writer within the caller's wait.
    pub fn close(&self, timeout: f64) -> Result<bool, String> {
        if !timeout.is_finite() || timeout < 0.0 {
            return Err("Close timeout must be finite and nonnegative".into());
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        let mut state = self.shared.lock();
        state.closing = true;
        self.shared.wake.notify_all();
        while !state.finished {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            state = self.shared.done.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(state);
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
        Ok(true)
    }
}

impl Journal for TraceJournal {
    fn submit(&self, event: Value) -> bool {
        TraceJournal::submit(self, &event)
    }
}

impl Drop for TraceJournal {
    /// Python's `with TraceJournal(...)` closes on exit.
    fn drop(&mut self) {
        let _ = self.close(2.0);
    }
}

/// `Path.resolve()` of an existing path, spelled as Python does.
pub(crate) fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(path).map(strip_verbatim)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    // `Path.resolve()` never shows the verbatim prefix canonicalize adds.
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn stats(state: &State, config: &Config) -> Value {
    let mut out = Map::new();
    out.insert("run_id".into(), json!(config.run_id));
    out.insert("submitted".into(), json!(state.submitted));
    out.insert("accepted".into(), json!(state.accepted));
    out.insert("written".into(), json!(state.written));
    out.insert("dropped".into(), json!(state.dropped));
    out.insert("unwritten".into(), json!(state.accepted - state.written));
    out.insert("pending".into(), json!(state.queue.len()));
    out.insert("queue_capacity".into(), json!(config.queue_capacity));
    out.insert("max_file_bytes".into(), json!(config.max_file_bytes));
    out.insert("closed".into(), json!(state.closing));
    out.insert("write_complete".into(), json!(state.finished && state.error.is_none() && state.dropped == 0
                                              && state.accepted == state.written));
    out.insert("error".into(), json!(state.error));
    out.insert("segments".into(), json!(state.segments));
    out.insert("segments_scope".into(), json!("recent_segment_names"));
    out.insert("segment_count".into(), json!(state.segment_count));
    out.insert("first_segment".into(), json!(state.first_segment));
    out.insert("last_segment".into(), json!(state.segments.back()));
    out.insert("package_capacity".into(), json!(config.package_capacity));
    out.insert("active_package_events".into(), json!(state.active_package_events));
    out.insert("archive_count".into(), json!(state.archive_count));
    out.insert("archived_events".into(), json!(state.archived_events));
    out.insert("archives".into(), json!(state.archives));
    out.insert("archives_scope".into(), json!("recent_archive_names"));
    Value::Object(out)
}

fn remember(list: &mut VecDeque<String>, name: String) {
    if list.len() == 128 {
        list.pop_front();
    }
    list.push_back(name);
}

/// Check closed ZIP contents before publishing it or deleting raw data.
pub fn verify_archive(path: &Path, manifest: &Value) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(File::open(path).map_err(os_error)?).map_err(os_error)?;
    let segments = manifest["segments"].as_array().cloned().unwrap_or_default();
    let mut expected: Vec<String> = segments.iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect();
    expected.push("manifest.json".into());
    expected.sort();
    expected.dedup();
    let mut names = Vec::new();
    for index in 0..archive.len() {
        names.push(archive.by_index(index).map_err(os_error)?.name().map_err(os_error)?.into_owned());
    }
    let entries = names.len();
    names.sort();
    names.dedup();
    if entries != expected.len() || names != expected {
        return Err("OSError: Archive entries do not match the sealed package".into());
    }
    let mut text = Vec::new();
    archive.by_name("manifest.json").map_err(os_error)?.read_to_end(&mut text).map_err(os_error)?;
    if serde_json::from_slice::<Value>(&text).ok().as_ref() != Some(manifest) {
        return Err("OSError: Archive manifest does not match the sealed package".into());
    }
    for segment in &segments {
        let entry = archive.by_name(segment["name"].as_str().unwrap_or_default()).map_err(os_error)?;
        if Some(entry.size()) != segment["bytes"].as_u64() {
            return Err("OSError: Archived segment size mismatch".into());
        }
    }
    // Reading every entry to its end checks each CRC (`testzip`).
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(os_error)?;
        std::io::copy(&mut entry, &mut std::io::sink()).map_err(|_| "OSError: Archive CRC verification failed".to_string())?;
    }
    Ok(())
}

fn archive_package(shared: &Shared, config: &Config, package_index: u64, segments: &[String], event_count: u64,
                   first_sequence: u64, last_sequence: u64) -> Result<(), String> {
    // Only this run's closed, directly contained segment files can be removed.
    let prefix = format!("trace-{}-", config.run_id);
    let mut rows = Vec::new();
    for name in segments {
        let path = config.directory.join(name);
        if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name.as_str()) || !name.starts_with(&prefix) {
            return Err("OSError: Archive source escaped its journal directory".into());
        }
        rows.push(json!({"name": name, "bytes": fs::metadata(&path).map_err(os_error)?.len()}));
    }
    let manifest = json!({"format_version": 1, "run_id": config.run_id, "package_index": package_index, "event_count": event_count,
                          "first_journal_sequence": first_sequence, "last_journal_sequence": last_sequence, "segments": rows});
    let name = format!("trace-{}-package-{package_index:06}.zip", config.run_id);
    let final_path = config.directory.join(&name);
    let temporary = config.directory.join(format!("{name}.tmp"));
    {
        let file = OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(os_error)?;
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(6));
        for segment in segments {
            writer.start_file(segment.as_str(), options).map_err(os_error)?;
            writer.write_all(&fs::read(config.directory.join(segment)).map_err(os_error)?).map_err(os_error)?;
        }
        writer.start_file("manifest.json", options).map_err(os_error)?;
        writer.write_all(pyjson::dumps(&manifest, MANIFEST).map_err(os_error)?.as_bytes()).map_err(os_error)?;
        writer.finish().map_err(os_error)?;
    }
    verify_archive(&temporary, &manifest)?;
    if final_path.exists() {
        return Err("FileExistsError: Refusing to replace an existing trace archive".into());
    }
    fs::rename(&temporary, &final_path).map_err(os_error)?;
    {
        let mut state = shared.lock();
        remember(&mut state.archives, name);
        state.archive_count += 1;
        state.archived_events += event_count;
        state.active_package_events = 0;
    }
    for segment in segments {
        fs::remove_file(config.directory.join(segment)).map_err(os_error)?;
    }
    Ok(())
}

fn run(shared: &Shared, config: &Config) {
    let mut stream: Option<File> = None;
    let result = (|| -> Result<(), String> {
        let (mut segment_size, mut segment_index, mut package_index) = (0u64, 0u64, 1u64);
        let mut package_segments: Vec<String> = Vec::new();
        let (mut package_events, mut first_sequence) = (0u64, None::<u64>);
        loop {
            let batch: Vec<Vec<u8>> = {
                let mut state = shared.lock();
                while state.queue.is_empty() && !state.closing {
                    state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                if state.queue.is_empty() {
                    break;
                }
                let take = state.queue.len().min(128);
                state.queue.drain(..take).collect()
            };
            for line in batch {
                if stream.is_none() || segment_size + line.len() as u64 > config.max_file_bytes {
                    stream = None;
                    segment_index += 1;
                    let name = format!("trace-{}-{segment_index:06}.jsonl", config.run_id);
                    stream = Some(OpenOptions::new().write(true).create_new(true).open(config.directory.join(&name)).map_err(os_error)?);
                    segment_size = 0;
                    {
                        let mut state = shared.lock();
                        remember(&mut state.segments, name.clone());
                        state.segment_count += 1;
                        if state.first_segment.is_none() {
                            state.first_segment = Some(name.clone());
                        }
                    }
                    package_segments.push(name);
                }
                stream.as_mut().unwrap().write_all(&line).map_err(os_error)?;
                segment_size += line.len() as u64;
                // Package limits count events; journal sequence may include rejected submissions.
                let head: Value = serde_json::from_slice(&line).map_err(|e| format!("ValueError: {e}"))?;
                let last_sequence = head["journal_sequence"].as_u64().unwrap_or_default();
                let first = *first_sequence.get_or_insert(last_sequence);
                package_events += 1;
                {
                    let mut state = shared.lock();
                    state.written += 1;
                    state.active_package_events = package_events;
                }
                if package_events == config.package_capacity {
                    stream = None;
                    archive_package(shared, config, package_index, &package_segments, package_events, first, last_sequence)?;
                    package_index += 1;
                    package_segments.clear();
                    package_events = 0;
                    first_sequence = None;
                    shared.lock().active_package_events = 0;
                }
            }
            // Flush each finite batch; a stuck disk never holds an action lock.
            if let Some(stream) = stream.as_mut() {
                stream.flush().map_err(os_error)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut state = shared.lock();
        state.error = Some(error);
        state.queue.clear();
    }
    drop(stream);
    let summary = {
        let mut state = shared.lock();
        state.finished = true;
        stats(&state, config)
    };
    let path = config.directory.join(format!("trace-{}-summary.json", config.run_id));
    let written = pyjson::dumps(&summary, MANIFEST).map_err(os_error).and_then(|text| fs::write(path, text).map_err(os_error));
    let mut state = shared.lock();
    if let Err(error) = written {
        state.error = Some(error);
    }
    shared.done.notify_all();
}

/// Read a run's archived packages and active raw files without duplicates.
pub fn iter_trace_events(directory: &Path, run_id: &str) -> Result<Vec<Value>, String> {
    if run_id.len() != 32 || !run_id.chars().all(|c| "0123456789abcdef".contains(c)) {
        return Err("ValueError: Expected a journal run UUID in hexadecimal form".into());
    }
    let mut names: Vec<String> = fs::read_dir(directory).map_err(os_error)?.filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string)).collect();
    // Python's sorted(Path) on Windows compares lowercased paths.
    names.sort_by_key(|n| n.to_lowercase());
    let prefix = format!("trace-{run_id}-");
    let lower = |n: &String| n.to_lowercase();
    let mut events = Vec::new();
    let mut last_archived_segment = 0u64;
    for name in names.iter().filter(|n| lower(n).starts_with(&prefix) && lower(n)[prefix.len()..].starts_with("package-") && lower(n).ends_with(".zip")) {
        let mut archive = zip::ZipArchive::new(File::open(directory.join(name)).map_err(os_error)?).map_err(os_error)?;
        let mut text = Vec::new();
        archive.by_name("manifest.json").map_err(os_error)?.read_to_end(&mut text).map_err(os_error)?;
        let manifest: Value = serde_json::from_slice(&text).map_err(|e| format!("ValueError: {e}"))?;
        if manifest["run_id"] != json!(run_id) {
            return Err("ValueError: Archive run identity mismatch".into());
        }
        for segment in manifest["segments"].as_array().cloned().unwrap_or_default() {
            let segment_name = segment["name"].as_str().unwrap_or_default().to_string();
            if Path::new(&segment_name).file_name().and_then(|n| n.to_str()) != Some(segment_name.as_str())
                || !segment_name.starts_with(&prefix) || !segment_name.ends_with(".jsonl") {
                return Err("ValueError: Invalid archive segment name".into());
            }
            let entry = archive.by_name(&segment_name).map_err(os_error)?;
            for line in BufReader::new(entry).split(b'\n') {
                let line = line.map_err(os_error)?;
                events.push(serde_json::from_slice(&line).map_err(|e| format!("ValueError: {e}"))?);
            }
            let number: u64 = segment_name.rsplit_once('-').unwrap().1.trim_end_matches(".jsonl").parse().map_err(|e| format!("ValueError: {e}"))?;
            last_archived_segment = last_archived_segment.max(number);
        }
    }
    for name in names.iter().filter(|n| lower(n).starts_with(&prefix) && lower(n).ends_with(".jsonl")) {
        let stem = &name[..name.len() - ".jsonl".len()];
        let number: u64 = stem.rsplit_once('-').unwrap().1.parse().map_err(|e| format!("ValueError: {e}"))?;
        if number <= last_archived_segment {
            continue;
        }
        for line in BufReader::new(File::open(directory.join(name)).map_err(os_error)?).lines() {
            events.push(serde_json::from_str(&line.map_err(os_error)?).map_err(|e| format!("ValueError: {e}"))?);
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bsgo-trace-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn events_rotate_into_verified_packages_and_read_back_once() {
        let dir = scratch("rotate");
        let journal = TraceJournal::new(&dir, 64, 5, 300, 200).unwrap();
        let run_id = journal.run_id.clone();
        assert_eq!((run_id.len(), &run_id[12..13]), (32, "4"));
        for index in 0..12 {
            assert!(journal.submit(&json!({"event": "tick", "index": index, "name": "Ärger ok"})));
        }
        assert!(!journal.submit(&json!([1])), "not a dictionary");
        assert!(!journal.submit(&json!({"blob": "x".repeat(300)})), "over the event limit");
        assert!(journal.submit(&json!({"event": "last"})));
        assert_eq!(journal.close(60.0), Ok(true), "writer finishes 13 events; 60 s because a loaded machine once took over 5 s");
        let stats = journal.stats();
        assert_eq!((stats["submitted"].clone(), stats["accepted"].clone(), stats["written"].clone(), stats["dropped"].clone()),
                   (json!(15), json!(13), json!(13), json!(2)));
        assert_eq!((stats["archive_count"].clone(), stats["archived_events"].clone(), stats["active_package_events"].clone()),
                   (json!(2), json!(10), json!(3)));
        assert_eq!(stats["write_complete"], json!(false), "drops make the write incomplete");
        assert!(!journal.submit(&json!({"event": "after close"})));
        let events = iter_trace_events(&dir, &run_id).unwrap();
        let sequences: Vec<u64> = events.iter().map(|e| e["journal_sequence"].as_u64().unwrap()).collect();
        assert_eq!(sequences, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 15]);
        assert_eq!(events[0]["payload"], json!({"event": "tick", "index": 0, "name": "Ärger ok"}));
        let raw: String = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl")).map(|p| fs::read_to_string(p).unwrap()).collect();
        assert!(raw.contains("\"payload\":{\"event\":\"tick\",\"index\":10,\"name\":\"Ärger ok\"}}\n"), "{raw}");
        let summary: Value = serde_json::from_str(&fs::read_to_string(dir.join(format!("trace-{run_id}-summary.json"))).unwrap()).unwrap();
        assert_eq!(summary["written"], json!(13));
        assert_eq!(iter_trace_events(&dir, "nope").unwrap_err(), "ValueError: Expected a journal run UUID in hexadecimal form");
        drop(journal);
        fs::remove_dir_all(&dir).unwrap();
    }
}
