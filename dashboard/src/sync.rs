//! Python's `threading.Event`: a flag threads can set and wait on with a timeout.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Event {
    flag: Mutex<bool>,
    changed: Condvar,
}

impl Event {
    pub fn new() -> Self {
        Event::default()
    }

    pub fn set(&self) {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.changed.notify_all();
    }

    pub fn clear(&self) {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    pub fn is_set(&self) -> bool {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until set or `timeout` seconds pass (`None`: forever); returns the flag.
    pub fn wait(&self, timeout: Option<f64>) -> bool {
        let mut flag = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = timeout.map(|t| Instant::now() + Duration::from_secs_f64(t.max(0.)));
        while !*flag {
            match deadline {
                None => flag = self.changed.wait(flag).unwrap_or_else(|e| e.into_inner()),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    flag = self.changed.wait_timeout(flag, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
        }
        *flag
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn wait_times_out_unset_and_wakes_when_set() {
        let event = Arc::new(Event::new());
        let started = Instant::now();
        assert!(!event.wait(Some(0.03)));
        assert!(started.elapsed() >= Duration::from_millis(29));
        let setter = Arc::clone(&event);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            setter.set();
        });
        assert!(event.wait(Some(5.)));
        thread.join().unwrap();
        assert!(event.is_set());
        event.clear();
        assert!(!event.wait(Some(0.)));
    }
}
