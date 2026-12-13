//! Python's `time.monotonic()`: seconds on the performance counter, shared with every
//! timestamp the API and logs publish.

#[cfg(windows)]
pub fn monotonic() -> f64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut count, mut frequency) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    count as f64 / frequency as f64
}

#[cfg(not(windows))]
pub fn monotonic() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// `datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")`.
pub fn utc_millis_z() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}
